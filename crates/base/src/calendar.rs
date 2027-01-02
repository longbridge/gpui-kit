use crate::{A11yDisabledExt as _, TestSupportExt as _};
use std::rc::Rc;

use crate::{LayoutDirection, LogicalStyledExt as _, h_flex, styled::StyledExt as _, v_flex};
use gpui::{
    AnyElement, App, Context, ElementId, Empty, Entity, EventEmitter, FocusHandle,
    InteractiveElement, IntoElement, ParentElement, Render, RenderOnce, SharedString,
    StatefulInteractiveElement, StyleRefinement, Styled, Window, div, px,
};
use jiff::civil::{self, Weekday};
use jiff::{Timestamp, tz::TimeZone};

/// A controlled calendar value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Date {
    Single(Option<civil::Date>),
    Range(Option<civil::Date>, Option<civil::Date>),
}

impl std::fmt::Display for Date {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Single(Some(date)) => write!(f, "{date}"),
            Self::Single(None) | Self::Range(None, None) => write!(f, "nil"),
            Self::Range(Some(start), Some(end)) => write!(f, "{start} - {end}"),
            Self::Range(Some(start), None) => write!(f, "{start} - nil"),
            Self::Range(None, Some(end)) => write!(f, "nil - {end}"),
        }
    }
}

impl From<civil::Date> for Date {
    fn from(value: civil::Date) -> Self {
        Self::Single(Some(value))
    }
}
impl From<(civil::Date, civil::Date)> for Date {
    fn from((start, end): (civil::Date, civil::Date)) -> Self {
        Self::Range(Some(start), Some(end))
    }
}

impl Date {
    pub fn is_some(&self) -> bool {
        matches!(self, Self::Single(Some(_)) | Self::Range(Some(_), _))
    }
    pub fn is_complete(&self) -> bool {
        matches!(self, Self::Single(Some(_)) | Self::Range(Some(_), Some(_)))
    }
    pub fn start(&self) -> Option<civil::Date> {
        match self {
            Self::Single(Some(v)) | Self::Range(Some(v), _) => Some(*v),
            _ => None,
        }
    }
    pub fn end(&self) -> Option<civil::Date> {
        match self {
            Self::Range(_, Some(v)) => Some(*v),
            _ => None,
        }
    }
    pub fn format(&self, format: &str) -> Option<SharedString> {
        match self {
            Self::Single(Some(v)) => Some(v.strftime(format).to_string().into()),
            Self::Range(Some(a), Some(b)) => {
                Some(format!("{} - {}", a.strftime(format), b.strftime(format)).into())
            }
            _ => None,
        }
    }
    pub fn is_active(&self, value: &civil::Date) -> bool {
        match self {
            Self::Single(v) => *v == Some(*value),
            Self::Range(a, b) => *a == Some(*value) || *b == Some(*value),
        }
    }
    pub fn is_single(&self) -> bool {
        matches!(self, Self::Single(_))
    }
    pub fn is_in_range(&self, value: &civil::Date) -> bool {
        matches!(self, Self::Range(Some(a), Some(b)) if value >= a && value <= b)
    }
}

pub struct IntervalMatcher {
    before: Option<civil::Date>,
    after: Option<civil::Date>,
}
pub struct RangeMatcher {
    from: Option<civil::Date>,
    to: Option<civil::Date>,
}
pub enum Matcher {
    DayOfWeek(Vec<u32>),
    Interval(IntervalMatcher),
    Range(RangeMatcher),
    Custom(Box<dyn Fn(&civil::Date) -> bool + Send + Sync>),
}
impl From<Vec<u32>> for Matcher {
    fn from(v: Vec<u32>) -> Self {
        Self::DayOfWeek(v)
    }
}
impl<F: Fn(&civil::Date) -> bool + Send + Sync + 'static> From<F> for Matcher {
    fn from(v: F) -> Self {
        Self::Custom(Box::new(v))
    }
}
impl Matcher {
    pub fn interval(before: Option<civil::Date>, after: Option<civil::Date>) -> Self {
        Self::Interval(IntervalMatcher { before, after })
    }
    pub fn range(from: Option<civil::Date>, to: Option<civil::Date>) -> Self {
        Self::Range(RangeMatcher { from, to })
    }
    pub fn custom<F: Fn(&civil::Date) -> bool + Send + Sync + 'static>(f: F) -> Self {
        Self::Custom(Box::new(f))
    }
    /// Checks the selected day or either present endpoint of a range.
    pub fn is_match(&self, date: &Date) -> bool {
        date.start().is_some_and(|day| self.matched(&day))
            || date.end().is_some_and(|day| self.matched(&day))
    }
    pub fn matched(&self, date: &civil::Date) -> bool {
        match self {
            Self::DayOfWeek(days) => {
                days.contains(&(date.weekday().to_sunday_zero_offset() as u32))
            }
            Self::Interval(v) => {
                v.before.is_some_and(|x| date < &x) || v.after.is_some_and(|x| date > &x)
            }
            Self::Range(v) => {
                !v.from.is_some_and(|x| date < &x) && !v.to.is_some_and(|x| date > &x)
            }
            Self::Custom(f) => f(date),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CalendarView {
    Day,
    Month,
    Year,
}
impl CalendarView {
    pub fn is_day(self) -> bool {
        self == Self::Day
    }
    pub fn is_month(self) -> bool {
        self == Self::Month
    }
    pub fn is_year(self) -> bool {
        self == Self::Year
    }
}

fn picker_grid_layout(view: CalendarView) -> Option<(u16, f32)> {
    match view {
        CalendarView::Day => None,
        CalendarView::Month => Some((3, 4.)),
        CalendarView::Year => Some((5, 4.)),
    }
}

pub enum CalendarEvent {
    Selected(Date),
}

pub struct CalendarState {
    pub focus_handle: FocusHandle,
    view: CalendarView,
    date: Date,
    current_year: i32,
    current_month: u8,
    years: Vec<Vec<i32>>,
    year_page: i32,
    number_of_months: usize,
    disabled_matcher: Option<Rc<Matcher>>,
    /// The time zone whose date is today, or `None` for the system's.
    time_zone: Option<TimeZone>,
    /// Day the keyboard cursor sits on (single tab stop, ARIA grid style).
    focused_day: Option<civil::Date>,
}

impl CalendarState {
    pub fn new(_: &mut Window, cx: &mut Context<Self>) -> Self {
        let today = jiff::ZonedDateTime::now().date();
        Self {
            focus_handle: cx.focus_handle(),
            view: CalendarView::Day,
            date: Date::Single(None),
            current_year: today.year().into(),
            current_month: today.month() as u8,
            years: vec![],
            year_page: 0,
            number_of_months: 1,
            disabled_matcher: None,
            time_zone: None,
            focused_day: None,
        }
        .year_range((i32::from(today.year()) - 50, i32::from(today.year()) + 50))
    }
    pub fn disabled_matcher(mut self, matcher: impl Into<Matcher>) -> Self {
        self.disabled_matcher = Some(Rc::new(matcher.into()));
        self
    }
    pub fn set_disabled_matcher(
        &mut self,
        matcher: impl Into<Matcher>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.disabled_matcher = Some(Rc::new(matcher.into()));
        cx.notify();
    }
    pub fn set_disabled_matcher_shared(&mut self, matcher: Option<Rc<Matcher>>) {
        self.disabled_matcher = matcher;
    }
    pub fn disabled_matcher_ref(&self) -> Option<&Matcher> {
        self.disabled_matcher.as_deref()
    }
    /// Set the time zone whose date is today: the day marked as today, the
    /// month a calendar with no date opens on, and the day the keyboard
    /// starts from. Default is the system's time zone.
    pub fn time_zone(mut self, time_zone: TimeZone) -> Self {
        self.apply_time_zone(Some(time_zone));
        self
    }
    /// Set the time zone whose date is today, or `None` for the system's.
    pub fn set_time_zone(&mut self, time_zone: Option<TimeZone>, cx: &mut Context<Self>) {
        if self.apply_time_zone(time_zone) {
            cx.notify();
        }
    }
    fn apply_time_zone(&mut self, time_zone: Option<TimeZone>) -> bool {
        if self.time_zone == time_zone {
            return false;
        }
        let before = self.today();
        self.time_zone = time_zone;
        self.follow_today(before, self.today());
        true
    }
    /// A calendar with no date that still shows the month of `before`, the
    /// old today, moves to the month of `after`, the new one.
    fn follow_today(&mut self, before: civil::Date, after: civil::Date) {
        let shows_before = (self.current_year, self.current_month)
            == (i32::from(before.year()), before.month() as u8);
        if self.date.start().is_none() && shows_before {
            self.current_year = after.year().into();
            self.current_month = after.month() as u8;
        }
    }
    pub fn set_date(&mut self, date: impl Into<Date>, _: &mut Window, cx: &mut Context<Self>) {
        if self.apply_date(date.into()) {
            cx.notify();
        }
    }
    pub fn apply_date(&mut self, date: Date) -> bool {
        if !self.accepts(&date) {
            return false;
        }
        self.date = date;
        self.focused_day = None;
        if let Some(v) = date.start() {
            self.current_month = v.month() as u8;
            self.current_year = v.year().into();
        }
        true
    }
    fn accepts(&self, date: &Date) -> bool {
        self.disabled_matcher
            .as_ref()
            .is_none_or(|m| !m.is_match(date))
    }
    pub fn select_date(&mut self, value: civil::Date) -> bool {
        let next = match self.date {
            Date::Single(_) => Date::Single(Some(value)),
            Date::Range(None, None) | Date::Range(None, Some(_)) => Date::Range(Some(value), None),
            Date::Range(Some(start), None) if value >= start => {
                Date::Range(Some(start), Some(value))
            }
            Date::Range(Some(_), None) | Date::Range(Some(_), Some(_)) => {
                Date::Range(Some(value), None)
            }
        };
        if !self.accepts(&next) {
            return false;
        }
        self.date = next;
        self.focus_day(value);
        self.date.is_complete()
    }
    /// Activates a day item and emits [`CalendarEvent::Selected`] once the
    /// controlled value is complete. This is the single pointer/keyboard
    /// activation path used by the calendar root.
    pub fn activate_date(&mut self, value: civil::Date, cx: &mut Context<Self>) -> bool {
        let complete = self.select_date(value);
        if complete {
            cx.emit(CalendarEvent::Selected(self.date()));
        }
        cx.notify();
        complete
    }
    pub fn date(&self) -> Date {
        self.date
    }
    pub fn set_number_of_months(&mut self, n: usize, _: &mut Window, cx: &mut Context<Self>) {
        self.number_of_months = n;
        cx.notify();
    }
    pub fn number_of_months(&self) -> usize {
        self.number_of_months
    }
    pub fn year_range(mut self, range: (i32, i32)) -> Self {
        self.apply_year_range(range);
        self
    }
    pub fn set_year_range(&mut self, range: (i32, i32), cx: &mut Context<Self>) {
        self.apply_year_range(range);
        cx.notify();
    }
    fn apply_year_range(&mut self, range: (i32, i32)) {
        self.years = (range.0..range.1)
            .collect::<Vec<_>>()
            .chunks(20)
            .map(<[_]>::to_vec)
            .collect();
        self.year_page = self.current_year_page().unwrap_or(0);
    }
    /// The page of `years` that holds the year being shown, if any does.
    fn current_year_page(&self) -> Option<i32> {
        self.years
            .iter()
            .position(|v| v.contains(&self.current_year))
            .map(|page| page as i32)
    }
    pub fn offset_year_month(&self, offset: usize) -> (i32, u32) {
        let n = self.current_month as i64 - 1 + offset as i64;
        (
            self.current_year + n.div_euclid(12) as i32,
            n.rem_euclid(12) as u32 + 1,
        )
    }
    pub fn days(&self) -> Vec<Vec<civil::Date>> {
        self.month_days().into_iter().flatten().collect()
    }
    /// Calendar weeks grouped by visible month. This preserves six-week
    /// months and is the preferred rendering API.
    pub fn month_days(&self) -> Vec<Vec<Vec<civil::Date>>> {
        (0..self.number_of_months)
            .map(|n| {
                days_in_month(
                    self.current_year,
                    self.current_month as u32 + n as u32,
                    Weekday::Sunday,
                )
            })
            .collect()
    }
    pub fn has_prev_year_page(&self) -> bool {
        self.year_page > 0
    }
    pub fn has_next_year_page(&self) -> bool {
        self.year_page < self.years.len() as i32 - 1
    }
    pub fn prev_year_page(&mut self) -> bool {
        if !self.has_prev_year_page() {
            false
        } else {
            self.year_page -= 1;
            true
        }
    }
    pub fn next_year_page(&mut self) -> bool {
        if !self.has_next_year_page() {
            false
        } else {
            self.year_page += 1;
            true
        }
    }
    pub fn prev_month(&mut self) {
        if self.current_month == 1 {
            self.current_year -= 1;
            self.current_month = 12;
        } else {
            self.current_month -= 1;
        }
    }
    pub fn next_month(&mut self) {
        if self.current_month == 12 {
            self.current_year += 1;
            self.current_month = 1;
        } else {
            self.current_month += 1;
        }
    }
    pub fn view(&self) -> CalendarView {
        self.view
    }
    pub fn set_view(&mut self, view: CalendarView) {
        // Open the year grid on the page of the year being shown, which may
        // have moved since the range was set.
        if view == CalendarView::Year
            && let Some(page) = self.current_year_page()
        {
            self.year_page = page;
        }
        self.view = view;
    }
    pub fn current_year(&self) -> i32 {
        self.current_year
    }
    pub fn current_month(&self) -> u8 {
        self.current_month
    }
    /// Today's date in the calendar's time zone, read on each call so that
    /// a state kept open across midnight marks the new day.
    pub fn today(&self) -> civil::Date {
        match &self.time_zone {
            Some(time_zone) => time_zone.to_datetime(Timestamp::now()).date(),
            None => jiff::ZonedDateTime::now().date(),
        }
    }
    pub fn years_on_page(&self) -> &[i32] {
        self.years
            .get(self.year_page as usize)
            .map(Vec::as_slice)
            .unwrap_or_default()
    }
    pub fn select_month(&mut self, month: u8) {
        self.current_month = month;
        self.view = CalendarView::Day;
    }
    pub fn select_year(&mut self, year: i32) {
        self.current_year = year;
        self.view = CalendarView::Day;
    }
}
impl CalendarState {
    /// The day the keyboard acts on: the moved-to day, else the selected
    /// day, else today, else the first of the visible month.
    fn keyboard_day(&self) -> civil::Date {
        let first = civil::Date::new(self.current_year as i16, self.current_month as i8, 1)
            .unwrap_or_else(|_| self.today());
        let visible = |d: &civil::Date| {
            let n = (d.year() as i32 - self.current_year) * 12 + d.month() as i32
                - self.current_month as i32;
            n >= 0 && (n as usize) < self.number_of_months.max(1)
        };
        // Each candidate has to be on the visible page, so a moved-to day the
        // view has since paged away from gives way to the selected day.
        self.focused_day
            .filter(visible)
            .or_else(|| self.date.start().filter(visible))
            .or_else(|| Some(self.today()).filter(visible))
            .unwrap_or(first)
    }

    /// Moves the keyboard day and pages the view so it stays visible.
    fn focus_day(&mut self, day: civil::Date) {
        self.focused_day = Some(day);
        let n = (day.year() as i32 - self.current_year) * 12 + day.month() as i32
            - self.current_month as i32;
        if n < 0 || n as usize >= self.number_of_months.max(1) {
            self.current_year = day.year().into();
            self.current_month = day.month() as u8;
        }
    }

    /// Handles the WAI-ARIA date picker keys in the day view. Returns
    /// whether the key was consumed.
    fn handle_key(
        &mut self,
        key: &str,
        shift: bool,
        first_day: Weekday,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.view.is_day() {
            return false;
        }
        let day = self.keyboard_day();
        let months = |n: i32| jiff::Span::new().months(n);
        // The week rows run right to left in RTL, so the next day is on the left.
        let rtl = LayoutDirection::global(cx).is_rtl();
        let target = match key {
            "left" if rtl => day.tomorrow().ok(),
            "left" => day.yesterday().ok(),
            "right" if rtl => day.yesterday().ok(),
            "right" => day.tomorrow().ok(),
            "up" => day.checked_sub(jiff::Span::new().days(7)).ok(),
            "down" => day.checked_add(jiff::Span::new().days(7)).ok(),
            "home" => {
                let back = (day.weekday().to_sunday_zero_offset() as i64
                    - first_day.to_sunday_zero_offset() as i64)
                    .rem_euclid(7);
                day.checked_sub(jiff::Span::new().days(back)).ok()
            }
            "end" => {
                let back = (day.weekday().to_sunday_zero_offset() as i64
                    - first_day.to_sunday_zero_offset() as i64)
                    .rem_euclid(7);
                day.checked_add(jiff::Span::new().days(6 - back)).ok()
            }
            "pageup" => day
                .checked_sub(if shift { months(12) } else { months(1) })
                .ok(),
            "pagedown" => day
                .checked_add(if shift { months(12) } else { months(1) })
                .ok(),
            "enter" | "space" => {
                self.activate_date(day, cx);
                return true;
            }
            _ => return false,
        };
        let Some(target) = target else { return false };
        self.focus_day(target);
        cx.notify();
        true
    }
}

impl EventEmitter<CalendarEvent> for CalendarState {}
impl Render for CalendarState {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        Empty
    }
}

/// The semantic kind of a calendar control rendered by [`Calendar`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CalendarItemKind {
    Previous,
    MonthToggle,
    YearToggle,
    Next,
    Weekday,
    Day,
    Month,
    Year,
}

/// State exposed to a calendar item slot. Applications may use it solely to
/// decorate the unstyled primitive; all interaction remains owned by base.
///
/// The fields are private and reached through the methods below, so that a new
/// one can be added without breaking the item slots.
#[derive(Clone, Copy, Debug)]
pub struct CalendarItemState {
    kind: CalendarItemKind,
    active: bool,
    in_range: bool,
    muted: bool,
    disabled: bool,
    today: bool,
}

impl CalendarItemState {
    /// Create a state for `kind`, with every flag off.
    pub fn new(kind: CalendarItemKind) -> Self {
        Self {
            kind,
            active: false,
            in_range: false,
            muted: false,
            disabled: false,
            today: false,
        }
    }

    pub fn active(mut self, active: bool) -> Self {
        self.active = active;
        self
    }

    /// Set whether the item is between the two ends of a range selection.
    pub fn in_range(mut self, in_range: bool) -> Self {
        self.in_range = in_range;
        self
    }

    /// Set whether the item is shown as secondary, e.g.: a weekday header or a
    /// day that belongs to the neighboring month.
    pub fn muted(mut self, muted: bool) -> Self {
        self.muted = muted;
        self
    }

    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    pub fn today(mut self, today: bool) -> Self {
        self.today = today;
        self
    }

    pub fn kind(&self) -> CalendarItemKind {
        self.kind
    }

    pub fn is_active(&self) -> bool {
        self.active
    }

    pub fn is_in_range(&self) -> bool {
        self.in_range
    }

    pub fn is_muted(&self) -> bool {
        self.muted
    }

    pub fn is_disabled(&self) -> bool {
        self.disabled
    }

    pub fn is_today(&self) -> bool {
        self.today
    }
}

/// An unstyled, pre-wired calendar item passed to the item slot.
#[derive(IntoElement)]
pub struct CalendarItem {
    base: crate::ObservedElement<gpui::Stateful<gpui::Div>>,
    state: CalendarItemState,
    style: StyleRefinement,
    children: Vec<AnyElement>,
}

impl CalendarItem {
    fn new(id: impl Into<ElementId>, state: CalendarItemState) -> Self {
        Self {
            base: div().id(id.into()).test_support(),
            state,
            style: StyleRefinement::default(),
            children: vec![],
        }
    }
    // Keep the default visible label available to assistive technology even
    // when a presentation assigns a role that does not derive a name from children.
    fn with_label(self, label: SharedString) -> Self {
        self.aria_label(label.clone()).child(label)
    }

    pub fn item_state(&self) -> CalendarItemState {
        self.state
    }

    /// Remove the default label so a styled facade can provide custom content.
    pub fn clear_children(mut self) -> Self {
        self.children.clear();
        self
    }
}
impl ParentElement for CalendarItem {
    fn extend(&mut self, elements: impl IntoIterator<Item = AnyElement>) {
        self.children.extend(elements);
    }
}
impl Styled for CalendarItem {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}
impl InteractiveElement for CalendarItem {
    fn interactivity(&mut self) -> &mut gpui::Interactivity {
        self.base.interactivity()
    }

    fn track_focus(mut self, handle: &gpui::FocusHandle) -> Self {
        self.base = self.base.track_focus(handle);
        self
    }
}
impl StatefulInteractiveElement for CalendarItem {}
impl RenderOnce for CalendarItem {
    fn render(self, _: &mut Window, _: &mut App) -> impl IntoElement {
        self.base
            .children(self.children)
            .refine_style(&self.style)
            .a11y_disabled(self.state.is_disabled())
    }
}

type ItemRenderer =
    Rc<dyn Fn(CalendarItem, CalendarItemState, &mut Window, &mut App) -> AnyElement>;
type Labeler = Rc<dyn Fn(CalendarItemKind, i32) -> SharedString>;

/// Complete unstyled calendar structure and behavior.
///
/// Base owns navigation, view switching, grids, disabled/selection state and
/// click handling. The UI crate only decorates the pre-wired item slot.
#[derive(IntoElement)]
pub struct Calendar {
    id: ElementId,
    state: Entity<CalendarState>,
    number_of_months: usize,
    first_day_of_week: Weekday,
    year_first: bool,
    style: StyleRefinement,
    item: ItemRenderer,
    label: Labeler,
}

impl Calendar {
    pub fn new(id: impl Into<ElementId>, state: &Entity<CalendarState>) -> Self {
        Self {
            id: id.into(),
            state: state.clone(),
            number_of_months: 1,
            first_day_of_week: Weekday::Sunday,
            year_first: false,
            style: StyleRefinement::default(),
            item: Rc::new(|item, _, _, _| item.into_any_element()),
            label: Rc::new(|kind, value| match kind {
                CalendarItemKind::Previous => "‹".into(),
                CalendarItemKind::Next => "›".into(),
                CalendarItemKind::Weekday => value.to_string().into(),
                _ => value.to_string().into(),
            }),
        }
    }
    pub fn number_of_months(mut self, count: usize) -> Self {
        self.number_of_months = count.max(1);
        self
    }
    pub fn first_day_of_week(mut self, day: Weekday) -> Self {
        self.first_day_of_week = day;
        self
    }
    /// Put the year before the month in the header, as locales such as
    /// Japanese and Chinese write a date.
    pub fn year_first(mut self, year_first: bool) -> Self {
        self.year_first = year_first;
        self
    }
    pub fn item(
        mut self,
        render: impl Fn(CalendarItem, CalendarItemState, &mut Window, &mut App) -> AnyElement + 'static,
    ) -> Self {
        self.item = Rc::new(render);
        self
    }
    pub fn label(
        mut self,
        label: impl Fn(CalendarItemKind, i32) -> SharedString + 'static,
    ) -> Self {
        self.label = Rc::new(label);
        self
    }

    fn render_item(
        &self,
        id: impl Into<ElementId>,
        state: CalendarItemState,
        value: i32,
        window: &mut Window,
        cx: &mut App,
    ) -> AnyElement {
        let label = (self.label)(state.kind(), value);
        (self.item)(
            CalendarItem::new(id, state).with_label(label),
            state,
            window,
            cx,
        )
    }
}
impl Styled for Calendar {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}

impl RenderOnce for Calendar {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let count = self.number_of_months;
        self.state
            .update(cx, |s, cx| s.set_number_of_months(count, window, cx));
        let view = self.state.read(cx).view();
        let mut header = h_flex()
            .flex_row_dir(cx)
            .items_center()
            .justify_between()
            .child({
                let st = CalendarItemState::new(CalendarItemKind::Previous).disabled(
                    view.is_month()
                        || (view.is_year() && !self.state.read(cx).has_prev_year_page()),
                );
                let mut item =
                    CalendarItem::new("calendar-prev", st).with_label((self.label)(st.kind(), 0));
                if !st.is_disabled() {
                    let entity = self.state.clone();
                    item = item.on_click(move |_, _window, cx| {
                        entity.update(cx, |s, cx| {
                            if s.view().is_day() {
                                s.prev_month();
                            } else {
                                s.prev_year_page();
                            }
                            cx.notify();
                        })
                    });
                }
                (self.item)(item, st, window, cx)
            });
        if count == 1 {
            let (month, year) = {
                let s = self.state.read(cx);
                (s.current_month() as i32, s.current_year())
            };
            let mut toggles = [
                (CalendarItemKind::MonthToggle, month, view.is_month()),
                (CalendarItemKind::YearToggle, year, view.is_year()),
            ];
            if self.year_first {
                toggles.reverse();
            }
            for (kind, value, active) in toggles {
                let st = CalendarItemState::new(kind).active(active);
                let entity = self.state.clone();
                let mut item = CalendarItem::new(format!("calendar-{kind:?}"), st)
                    .with_label((self.label)(kind, value));
                item = item.on_click(move |_, _, cx| {
                    entity.update(cx, |s, cx| {
                        s.set_view(
                            if s.view()
                                == match kind {
                                    CalendarItemKind::MonthToggle => CalendarView::Month,
                                    _ => CalendarView::Year,
                                }
                            {
                                CalendarView::Day
                            } else {
                                match kind {
                                    CalendarItemKind::MonthToggle => CalendarView::Month,
                                    _ => CalendarView::Year,
                                }
                            },
                        );
                        cx.notify();
                    })
                });
                header = header.child((self.item)(item, st, window, cx));
            }
        } else {
            for offset in 0..count {
                let (y, m) = self.state.read(cx).offset_year_month(offset);
                let month = (self.label)(CalendarItemKind::MonthToggle, m as i32);
                let year = SharedString::from(y.to_string());
                let (first, second) = if self.year_first {
                    (year, month)
                } else {
                    (month, year)
                };
                header = header.child(
                    div()
                        .text_sm()
                        .font_medium()
                        .child(v_flex().items_center().child(first).child(second)),
                );
            }
        }
        header = header.child({
            let st = CalendarItemState::new(CalendarItemKind::Next).disabled(
                view.is_month() || (view.is_year() && !self.state.read(cx).has_next_year_page()),
            );
            let mut item =
                CalendarItem::new("calendar-next", st).with_label((self.label)(st.kind(), 0));
            if !st.is_disabled() {
                let entity = self.state.clone();
                item = item.on_click(move |_, _, cx| {
                    entity.update(cx, |s, cx| {
                        if s.view().is_day() {
                            s.next_month()
                        } else {
                            s.next_year_page();
                        }
                        cx.notify();
                    })
                });
            }
            (self.item)(item, st, window, cx)
        });

        let mut body = match picker_grid_layout(view) {
            None => h_flex().flex_row_dir(cx).justify_around(),
            Some((columns, horizontal_gap)) => {
                div().grid().grid_cols(columns).gap_x(px(horizontal_gap))
            }
        };
        if view.is_day() {
            for offset in 0..count {
                let (year, month_number) = self.state.read(cx).offset_year_month(offset);
                let weeks = days_in_month(year, month_number, self.first_day_of_week);
                let mut month = v_flex();
                let mut header_row = h_flex().flex_row_dir(cx);
                for weekday in 0..7 {
                    let st = CalendarItemState::new(CalendarItemKind::Weekday)
                        .muted(true)
                        .disabled(true);
                    header_row = header_row.child(self.render_item(
                        format!("weekday-{offset}-{weekday}"),
                        st,
                        (weekday + self.first_day_of_week.to_sunday_zero_offset() as i32) % 7,
                        window,
                        cx,
                    ));
                }
                month = month.child(header_row);
                let today = self.state.read(cx).today();
                for (week_index, week) in weeks.iter().enumerate() {
                    let mut week_row = h_flex().flex_row_dir(cx);
                    for date in week {
                        let date = *date;
                        let st = {
                            let s = self.state.read(cx);
                            let (_, m) = s.offset_year_month(offset);
                            let disabled =
                                s.disabled_matcher_ref().is_some_and(|x| x.matched(&date));
                            CalendarItemState::new(CalendarItemKind::Day)
                                .active(s.date().is_active(&date))
                                .in_range(s.date().is_in_range(&date))
                                .muted(date.month() as u32 != m || disabled)
                                .disabled(disabled)
                                .today(date == today)
                        };
                        let mut item =
                            CalendarItem::new(format!("calendar-{date}-{offset}-{week_index}"), st)
                                .with_label((self.label)(st.kind(), date.day() as i32))
                                .aria_label(date.to_string());
                        if !st.is_disabled() {
                            let entity = self.state.clone();
                            item = item.on_click(move |_, _, cx| {
                                entity.update(cx, |s, cx| {
                                    s.activate_date(date, cx);
                                })
                            });
                        }
                        week_row = week_row.child((self.item)(item, st, window, cx));
                    }
                    month = month.child(week_row);
                }
                body = body.child(month);
            }
        } else if view.is_month() {
            let current = self.state.read(cx).current_month();
            for month in 1..=12u8 {
                let st = CalendarItemState::new(CalendarItemKind::Month).active(month == current);
                let entity = self.state.clone();
                let item = CalendarItem::new(format!("calendar-month-{month}"), st)
                    .with_label((self.label)(st.kind(), month as i32))
                    .on_click(move |_, _, cx| {
                        entity.update(cx, |s, cx| {
                            s.select_month(month);
                            cx.notify();
                        })
                    });
                body = body.child((self.item)(item, st, window, cx));
            }
        } else {
            let current = self.state.read(cx).current_year();
            let years = self.state.read(cx).years_on_page().to_vec();
            for year in years {
                let st = CalendarItemState::new(CalendarItemKind::Year).active(year == current);
                let entity = self.state.clone();
                let item = CalendarItem::new(format!("calendar-year-{year}"), st)
                    .with_label((self.label)(st.kind(), year))
                    .on_click(move |_, _, cx| {
                        entity.update(cx, |s, cx| {
                            s.select_year(year);
                            cx.notify();
                        })
                    });
                body = body.child((self.item)(item, st, window, cx));
            }
        }
        let entity = self.state.clone();
        let first_day = self.first_day_of_week;
        v_flex()
            .id(self.id)
            .track_focus(&self.state.read(cx).focus_handle)
            .on_key_down(move |event, window, cx| {
                let modifiers = event.keystroke.modifiers;
                if window.default_prevented()
                    || event.keystroke.is_ime_in_progress()
                    || modifiers.control
                    || modifiers.alt
                    || modifiers.platform
                {
                    return;
                }
                let key = event.keystroke.key.clone();
                let handled = entity.update(cx, |s, cx| {
                    s.handle_key(&key, modifiers.shift, first_day, cx)
                });
                if handled {
                    window.prevent_default();
                    cx.stop_propagation();
                }
            })
            .child(header)
            .child(body)
            .refine_style(&self.style)
    }
}

fn days_in_month(year: i32, month: u32, first_day: Weekday) -> Vec<Vec<civil::Date>> {
    let total = year as i64 * 12 + month as i64 - 1;
    let year = total.div_euclid(12);
    let month = total.rem_euclid(12) as i8 + 1;
    // `civil::Date` represents a limited range of years. A month outside it
    // has no grid to draw, and at the lower limit the first week may begin
    // before the earliest representable day.
    let Ok(year) = i16::try_from(year) else {
        return Vec::new();
    };
    let Ok(first) = civil::Date::new(year, month, 1) else {
        return Vec::new();
    };
    let offset = first.weekday().since(first_day);
    let start = first
        .checked_sub(jiff::Span::new().days(offset))
        .unwrap_or(civil::Date::MIN);
    let count = (first.days_in_month() + offset) as usize;
    start
        .series(jiff::Span::new().days(1))
        .take(count.div_ceil(7) * 7)
        .collect::<Vec<_>>()
        .chunks(7)
        .map(<[_]>::to_vec)
        .collect()
}

#[cfg(test)]
mod tests {
    use std::{cell::RefCell, rc::Rc};

    use gpui::{
        AppContext as _, Context, Element as _, Entity, IntoElement, Render, Subscription, Window,
    };

    use super::*;

    #[gpui::test]
    fn calendar_keyboard_moves_pages_and_selects(cx: &mut gpui::TestAppContext) {
        let (state, cx) = cx.add_window_view(|window, cx| CalendarState::new(window, cx));
        cx.update(|_, cx| {
            state.update(cx, |s, cx| {
                s.apply_date(Date::Single(Some(civil::date(2026, 1, 30))));
                let first = Weekday::Sunday;
                assert!(s.handle_key("right", false, first, cx));
                assert!(s.handle_key("right", false, first, cx));
                assert_eq!(s.keyboard_day(), civil::date(2026, 2, 1));
                assert_eq!((s.current_year(), s.current_month()), (2026, 2));
                assert!(s.handle_key("up", false, first, cx));
                assert_eq!(s.keyboard_day(), civil::date(2026, 1, 25));
                assert!(s.handle_key("pagedown", false, first, cx));
                assert_eq!(s.keyboard_day(), civil::date(2026, 2, 25));
                assert!(s.handle_key("pageup", true, first, cx));
                assert_eq!(s.keyboard_day(), civil::date(2025, 2, 25));
                assert!(s.handle_key("home", false, first, cx));
                assert_eq!(s.keyboard_day().weekday(), Weekday::Sunday);
                assert!(s.handle_key("end", false, first, cx));
                assert_eq!(s.keyboard_day().weekday(), Weekday::Saturday);
                let day = s.keyboard_day();
                assert!(s.handle_key("enter", false, first, cx));
                assert_eq!(s.date(), Date::Single(Some(day)));
                assert!(!s.handle_key("a", false, first, cx));
                s.set_view(CalendarView::Month);
                assert!(!s.handle_key("right", false, first, cx));
            })
        });
    }

    #[gpui::test]
    fn calendar_keyboard_starts_from_the_selected_day_after_the_view_moves(
        cx: &mut gpui::TestAppContext,
    ) {
        let (state, cx) = cx.add_window_view(|window, cx| CalendarState::new(window, cx));
        cx.update(|_, cx| {
            state.update(cx, |s, cx| {
                let first = Weekday::Sunday;
                s.apply_date(Date::Single(Some(civil::date(2026, 1, 15))));
                assert!(s.handle_key("right", false, first, cx));
                assert_eq!(s.keyboard_day(), civil::date(2026, 1, 16));

                // The app selects a day in another month: the view follows it,
                // and the keyboard starts from it, not from the 1st.
                s.apply_date(Date::Single(Some(civil::date(2026, 3, 10))));
                assert_eq!(s.keyboard_day(), civil::date(2026, 3, 10));
                assert!(s.handle_key("right", false, first, cx));
                assert_eq!(s.keyboard_day(), civil::date(2026, 3, 11));
            })
        });
    }

    #[gpui::test]
    fn calendar_keyboard_starts_from_a_newly_selected_day(cx: &mut gpui::TestAppContext) {
        let (state, cx) = cx.add_window_view(|window, cx| CalendarState::new(window, cx));
        cx.update(|_, cx| {
            state.update(cx, |s, cx| {
                let first = Weekday::Sunday;
                s.apply_date(Date::Single(Some(civil::date(2026, 1, 15))));
                assert!(s.handle_key("right", false, first, cx));
                s.activate_date(civil::date(2026, 1, 20), cx);
                assert_eq!(s.keyboard_day(), civil::date(2026, 1, 20));

                assert!(s.handle_key("right", false, first, cx));
                s.apply_date(Date::Single(Some(civil::date(2026, 1, 5))));
                assert_eq!(s.keyboard_day(), civil::date(2026, 1, 5));
            })
        });
    }

    #[gpui::test]
    fn selecting_a_visible_day_keeps_the_page(cx: &mut gpui::TestAppContext) {
        let s = state(cx, Date::Range(None, None));
        s.update(cx, |s, _| {
            s.number_of_months = 2;
            (s.current_year, s.current_month) = (2026, 1);

            s.select_date(civil::date(2026, 2, 10));
            assert_eq!((s.current_year(), s.current_month()), (2026, 1));

            s.next_month();
            s.next_month();
            assert!(s.select_date(civil::date(2026, 4, 5)));
            assert_eq!((s.current_year(), s.current_month()), (2026, 3));

            s.select_date(civil::date(2026, 5, 1));
            assert_eq!((s.current_year(), s.current_month()), (2026, 5));
        });
    }

    #[gpui::test]
    fn calendar_arrow_keys_follow_the_mirrored_week_in_rtl(cx: &mut gpui::TestAppContext) {
        let (state, cx) = cx.add_window_view(|window, cx| CalendarState::new(window, cx));
        cx.update(|_, cx| {
            LayoutDirection::Rtl.set_global(cx);
            state.update(cx, |s, cx| {
                s.apply_date(Date::Single(Some(civil::date(2026, 1, 15))));
                let first = Weekday::Sunday;
                // The week runs right to left, so the next day is on the left.
                assert!(s.handle_key("left", false, first, cx));
                assert_eq!(s.keyboard_day(), civil::date(2026, 1, 16));
                assert!(s.handle_key("right", false, first, cx));
                assert!(s.handle_key("right", false, first, cx));
                assert_eq!(s.keyboard_day(), civil::date(2026, 1, 14));
                // Home and End still go to the week's first and last day.
                assert!(s.handle_key("home", false, first, cx));
                assert_eq!(s.keyboard_day().weekday(), Weekday::Sunday);
                assert!(s.handle_key("end", false, first, cx));
                assert_eq!(s.keyboard_day().weekday(), Weekday::Saturday);
            })
        });
    }

    #[gpui::test]
    fn calendar_items_expose_names_in_every_view(cx: &mut gpui::TestAppContext) {
        use gpui::accesskit;
        struct Names {
            calendar: Entity<CalendarState>,
            labels: Rc<RefCell<Vec<(CalendarItemKind, String)>>>,
        }
        impl Render for Names {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                let labels = self.labels.clone();
                labels.borrow_mut().clear();
                Calendar::new("named-calendar", &self.calendar).item(move |item, state, _, _| {
                    let mut node = accesskit::Node::new(accesskit::Role::Button);
                    item.base.write_a11y_info(&mut node);
                    labels
                        .borrow_mut()
                        .push((state.kind(), node.label().unwrap_or("").to_string()));
                    item.into_any_element()
                })
            }
        }
        let (view, cx) = cx.add_window_view(|window, cx| Names {
            calendar: cx.new(|cx| CalendarState::new(window, cx)),
            labels: Rc::new(RefCell::new(Vec::new())),
        });
        for mode in [CalendarView::Day, CalendarView::Month, CalendarView::Year] {
            cx.update(|window, cx| {
                view.read(cx).calendar.clone().update(cx, |state, cx| {
                    state.apply_date(Date::Single(Some(civil::date(2026, 9, 7))));
                    state.set_view(mode);
                    cx.notify();
                });
                window.draw(cx).clear(cx);
                let labels = view.read(cx).labels.borrow();
                assert!(!labels.is_empty());
                for (kind, label) in labels.iter() {
                    assert!(!label.is_empty(), "missing name for {kind:?}");
                }
                if mode.is_day() {
                    assert!(labels.iter().any(
                        |(kind, label)| *kind == CalendarItemKind::Day && label == "2026-09-07"
                    ));
                }
            });
        }
    }

    struct EventHarness {
        calendar: Entity<CalendarState>,
        events: Rc<RefCell<Vec<Date>>>,
        _subscription: Option<Subscription>,
    }
    impl EventHarness {
        fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
            let calendar = cx.new(|cx| CalendarState::new(window, cx));
            let events = Rc::new(RefCell::new(Vec::new()));
            let mut this = Self {
                calendar: calendar.clone(),
                events: events.clone(),
                _subscription: None,
            };
            this._subscription = Some(cx.subscribe(&calendar, move |_, _, event, _| {
                let CalendarEvent::Selected(date) = event;
                events.borrow_mut().push(*date);
            }));
            this
        }
    }
    impl Render for EventHarness {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            Empty
        }
    }
    fn state(cx: &mut gpui::TestAppContext, date: Date) -> gpui::Entity<CalendarState> {
        let (state, _) = cx.add_window_view(CalendarState::new);
        state.update(cx, |state, _| {
            state.date = date;
        });
        state
    }
    #[gpui::test]
    fn today_follows_the_system_clock(cx: &mut gpui::TestAppContext) {
        let (state, cx) = cx.add_window_view(CalendarState::new);
        // `today` is read from the clock rather than stored when the state is
        // created, so a calendar kept open past midnight marks the new day.
        let before = jiff::ZonedDateTime::now().date();
        let today = state.read_with(cx, |s, _| s.today());
        let after = jiff::ZonedDateTime::now().date();
        assert!(today == before || today == after);
    }

    #[gpui::test]
    fn today_follows_the_time_zone(cx: &mut gpui::TestAppContext) {
        let (state, cx) = cx.add_window_view(CalendarState::new);
        // Fourteen hours ahead of UTC and twelve behind: 26 hours apart, so
        // never on the same date, whatever the system's zone.
        let zones = [
            TimeZone::fixed(jiff::tz::offset(14)),
            TimeZone::fixed(jiff::tz::offset(-12)),
        ];
        let mut days = Vec::new();
        for zone in zones {
            let before = zone.to_datetime(Timestamp::now()).date();
            let today = state.update(cx, |s, cx| {
                s.set_time_zone(Some(zone.clone()), cx);
                s.today()
            });
            let after = zone.to_datetime(Timestamp::now()).date();
            assert!(today == before || today == after, "today in {zone:?}");
            days.push(today);
        }
        assert_ne!(days[0], days[1]);

        state.update(cx, |s, cx| s.set_time_zone(None, cx));
        let before = jiff::ZonedDateTime::now().date();
        let today = state.read_with(cx, |s, _| s.today());
        let after = jiff::ZonedDateTime::now().date();
        assert!(
            today == before || today == after,
            "`None` is the system's zone"
        );
    }

    #[gpui::test]
    fn a_new_today_moves_only_a_calendar_with_no_date(cx: &mut gpui::TestAppContext) {
        // Today in the old zone, then in the new one.
        let (before, after) = (civil::date(2026, 12, 31), civil::date(2027, 1, 1));
        let s = state(cx, Date::Single(None));
        s.update(cx, |s, _| {
            (s.current_year, s.current_month) = (2026, 12);
            s.follow_today(before, after);
            assert_eq!((s.current_year(), s.current_month()), (2027, 1));

            // A month paged to stays.
            (s.current_year, s.current_month) = (2026, 6);
            s.follow_today(before, after);
            assert_eq!((s.current_year(), s.current_month()), (2026, 6));

            // A calendar with a date stays on it.
            assert!(s.apply_date(Date::Single(Some(civil::date(2026, 12, 10)))));
            s.follow_today(before, after);
            assert_eq!((s.current_year(), s.current_month()), (2026, 12));
        });
    }

    #[gpui::test]
    fn range_selection_restarts_and_completes(cx: &mut gpui::TestAppContext) {
        let s = state(cx, Date::Range(None, None));
        let a = civil::date(2025, 2, 10);
        let b = civil::date(2025, 2, 12);
        s.update(cx, |s, _| {
            assert!(!s.select_date(a));
            assert!(s.select_date(b));
        });
        assert_eq!(
            s.read_with(cx, |s, _| s.date()),
            Date::Range(Some(a), Some(b))
        );
        s.update(cx, |s, _| assert!(!s.select_date(a)));
        assert_eq!(s.read_with(cx, |s, _| s.date()), Date::Range(Some(a), None));
    }
    #[gpui::test]
    fn a_partial_range_cannot_start_or_end_on_a_disabled_day(cx: &mut gpui::TestAppContext) {
        let enabled = civil::date(2025, 1, 31);
        let disabled = civil::date(2025, 2, 1);
        let empty = Date::Range(None, None);
        let calendar = state(cx, empty);
        calendar.update(cx, |calendar, _| {
            calendar.set_disabled_matcher_shared(Some(Rc::new(Matcher::custom(move |day| {
                *day == disabled
            }))));
            let partial = Date::Range(Some(enabled), None);
            assert!(calendar.apply_date(partial));
            assert!(!calendar.apply_date(Date::Range(Some(disabled), None)));
            assert!(!calendar.apply_date(Date::Range(None, Some(disabled))));
            assert_eq!(calendar.date(), partial);
            assert_eq!(calendar.current_month(), 1);
            assert!(calendar.apply_date(Date::Range(None, Some(enabled))));
            assert!(calendar.apply_date(empty));
        });
    }

    #[gpui::test]
    fn disabled_date_is_rejected(cx: &mut gpui::TestAppContext) {
        let s = state(cx, Date::Single(None));
        s.update(cx, |s, _| {
            s.disabled_matcher = Some(Rc::new(Matcher::range(
                Some(civil::date(2025, 1, 1)),
                Some(civil::date(2025, 1, 31)),
            )))
        });
        s.update(cx, |s, _| assert!(!s.select_date(civil::date(2025, 1, 2))));
    }
    #[gpui::test]
    fn month_navigation_crosses_year(cx: &mut gpui::TestAppContext) {
        let s = state(cx, Date::Single(Some(civil::date(2025, 1, 1))));
        s.update(cx, |s, _| {
            s.apply_date(Date::Single(Some(civil::date(2025, 1, 1))));
            s.prev_month();
        });
        assert_eq!(
            s.read_with(cx, |s, _| (s.current_year(), s.current_month())),
            (2024, 12)
        );
        s.update(cx, |s, _| s.next_month());
        assert_eq!(
            s.read_with(cx, |s, _| (s.current_year(), s.current_month())),
            (2025, 1)
        );
    }

    #[gpui::test]
    fn months_at_the_date_limits_render_without_panicking(cx: &mut gpui::TestAppContext) {
        let s = state(cx, Date::Single(None));
        s.update(cx, |s, _| {
            s.apply_date(Date::Single(Some(civil::date(9999, 12, 31))));
            s.number_of_months = 2;
            let months = s.month_days();
            assert_eq!(months.len(), 2);
            let december = months[0]
                .iter()
                .flatten()
                .copied()
                .collect::<Vec<civil::Date>>();
            for day in 1..=31 {
                let date = civil::date(9999, 12, day);
                assert_eq!(
                    december.iter().filter(|d| **d == date).count(),
                    1,
                    "{date} appears once"
                );
            }
            assert!(
                months[1].is_empty(),
                "the month past the maximum has no days"
            );

            // Paging one month past the maximum date also draws nothing.
            s.number_of_months = 1;
            s.next_month();
            assert!(s.month_days()[0].is_empty());

            s.apply_date(Date::Single(Some(civil::date(-9999, 1, 1))));
            let january = s.month_days()[0]
                .iter()
                .flatten()
                .copied()
                .collect::<Vec<civil::Date>>();
            for day in 1..=31 {
                let date = civil::date(-9999, 1, day);
                assert_eq!(
                    january.iter().filter(|d| **d == date).count(),
                    1,
                    "{date} appears once"
                );
            }
        });
    }

    #[gpui::test]
    fn year_first_puts_the_year_toggle_before_the_month_toggle(cx: &mut gpui::TestAppContext) {
        struct Header {
            calendar: Entity<CalendarState>,
            year_first: bool,
            toggles: Rc<RefCell<Vec<CalendarItemKind>>>,
        }
        impl Render for Header {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                let toggles = self.toggles.clone();
                toggles.borrow_mut().clear();
                Calendar::new("header-calendar", &self.calendar)
                    .year_first(self.year_first)
                    .item(move |item, state, _, _| {
                        if matches!(
                            state.kind(),
                            CalendarItemKind::MonthToggle | CalendarItemKind::YearToggle
                        ) {
                            toggles.borrow_mut().push(state.kind());
                        }
                        item.into_any_element()
                    })
            }
        }
        for (year_first, expected) in [
            (
                false,
                [CalendarItemKind::MonthToggle, CalendarItemKind::YearToggle],
            ),
            (
                true,
                [CalendarItemKind::YearToggle, CalendarItemKind::MonthToggle],
            ),
        ] {
            let (view, cx) = cx.add_window_view(|window, cx| Header {
                calendar: cx.new(|cx| CalendarState::new(window, cx)),
                year_first,
                toggles: Rc::new(RefCell::new(Vec::new())),
            });
            cx.update(|window, cx| {
                window.draw(cx).clear(cx);
                assert_eq!(*view.read(cx).toggles.borrow(), expected);
            });
        }
    }

    #[gpui::test]
    fn new_disabled_days_redraw_the_calendar(cx: &mut gpui::TestAppContext) {
        let (state, cx) = cx.add_window_view(|window, cx| CalendarState::new(window, cx));
        let notified = Rc::new(std::cell::Cell::new(0));
        let _subscription = cx.update(|_, cx| {
            cx.observe(&state, {
                let notified = notified.clone();
                move |_, _| notified.set(notified.get() + 1)
            })
        });

        cx.update(|window, cx| {
            state.update(cx, |state, cx| {
                state.set_disabled_matcher(vec![0, 6], window, cx)
            });
        });
        assert_eq!(notified.get(), 1);
    }

    #[gpui::test]
    fn six_week_month_is_not_truncated(cx: &mut gpui::TestAppContext) {
        let s = state(cx, Date::Single(Some(civil::date(2025, 8, 1))));
        s.update(cx, |s, _| {
            s.apply_date(Date::Single(Some(civil::date(2025, 8, 1))));
            assert_eq!(s.month_days().len(), 1);
            assert_eq!(s.month_days()[0].len(), 6);
            assert_eq!(s.days().len(), 6);
            assert_eq!(s.month_days()[0][5][0].day(), 31);
        });
    }

    #[gpui::test]
    fn day_month_and_year_views_have_complete_transitions(cx: &mut gpui::TestAppContext) {
        let s = state(cx, Date::Single(None));
        s.update(cx, |s, _| {
            assert_eq!(s.view(), CalendarView::Day);
            s.set_view(CalendarView::Month);
            s.select_month(11);
            assert_eq!((s.view(), s.current_month()), (CalendarView::Day, 11));
            s.set_view(CalendarView::Year);
            s.select_year(2032);
            assert_eq!((s.view(), s.current_year()), (CalendarView::Day, 2032));
        });
    }

    #[test]
    fn picker_views_use_stable_grid_layouts() {
        assert_eq!(picker_grid_layout(CalendarView::Month), Some((3, 4.)));
        assert_eq!(picker_grid_layout(CalendarView::Year), Some((5, 4.)));
        assert_eq!(picker_grid_layout(CalendarView::Day), None);
    }

    #[gpui::test]
    fn year_view_opens_on_the_page_of_the_shown_year(cx: &mut gpui::TestAppContext) {
        let s = state(cx, Date::Single(None));
        s.update(cx, |s, _| {
            s.apply_year_range((1976, 2076));
            s.apply_date(Date::Single(Some(civil::date(1990, 6, 1))));
            s.set_view(CalendarView::Year);
            assert!(s.years_on_page().contains(&1990));

            // Paging the year grid away and reopening it comes back too.
            s.next_year_page();
            s.set_view(CalendarView::Day);
            s.set_view(CalendarView::Year);
            assert!(s.years_on_page().contains(&1990));
        });
    }

    #[gpui::test]
    fn year_page_navigation_respects_both_bounds(cx: &mut gpui::TestAppContext) {
        let s = state(cx, Date::Single(None));
        s.update(cx, |s, _| {
            s.apply_year_range((2000, 2041));
            while s.prev_year_page() {}
            assert!(!s.has_prev_year_page());
            assert!(!s.prev_year_page());
            assert!(s.next_year_page());
            while s.next_year_page() {}
            assert!(!s.has_next_year_page());
            assert!(!s.next_year_page());
        });
    }

    #[gpui::test]
    fn activation_emits_only_for_complete_enabled_values(cx: &mut gpui::TestAppContext) {
        let (harness, _) = cx.add_window_view(EventHarness::new);
        let s = harness.read_with(cx, |h, _| h.calendar.clone());
        s.update(cx, |s, _| s.date = Date::Range(None, None));
        let start = civil::date(2025, 4, 4);
        let end = civil::date(2025, 4, 8);
        s.update(cx, |s, cx| {
            assert!(!s.activate_date(start, cx));
            assert!(s.activate_date(end, cx));
            assert_eq!(s.date(), Date::Range(Some(start), Some(end)));
            s.set_disabled_matcher_shared(Some(Rc::new(Matcher::custom(move |d| *d == start))));
            assert!(!s.activate_date(start, cx));
            assert_eq!(s.date(), Date::Range(Some(start), Some(end)));
        });
        assert_eq!(
            harness.read_with(cx, |h, _| h.events.borrow().clone()),
            vec![Date::Range(Some(start), Some(end))]
        );

        s.update(cx, |s, cx| {
            s.date = Date::Single(None);
            assert!(s.activate_date(end, cx));
            assert_eq!(s.date(), Date::Single(Some(end)));
        });
        assert_eq!(
            harness.read_with(cx, |h, _| h.events.borrow().clone()),
            vec![Date::Range(Some(start), Some(end)), Date::Single(Some(end))]
        );
    }

    struct DisabledItemProbe {
        nodes: std::rc::Rc<std::cell::RefCell<Vec<(bool, gpui::accesskit::Node)>>>,
    }

    impl gpui::Render for DisabledItemProbe {
        fn render(&mut self, _: &mut Window, _: &mut gpui::Context<Self>) -> impl IntoElement {
            let nodes = self.nodes.clone();
            gpui::canvas(
                move |_, window, cx| {
                    let mut nodes = nodes.borrow_mut();
                    nodes.clear();
                    for disabled in [false, true] {
                        let mut node = gpui::accesskit::Node::new(gpui::accesskit::Role::Button);
                        CalendarItem::new(
                            "disabled-probe",
                            CalendarItemState::new(CalendarItemKind::Day).disabled(disabled),
                        )
                        .render(window, cx)
                        .into_element()
                        .write_a11y_info(&mut node);
                        nodes.push((disabled, node));
                    }
                },
                |_, _, _, _| {},
            )
        }
    }

    #[gpui::test]
    fn a_disabled_calendar_item_marks_its_node_disabled(cx: &mut gpui::TestAppContext) {
        let nodes = std::rc::Rc::default();
        let (_, view) = cx.add_window_view({
            let nodes = std::rc::Rc::clone(&nodes);
            move |_, _| DisabledItemProbe { nodes }
        });
        view.update(|window, cx| window.draw(cx).clear(cx));

        let nodes = nodes.borrow();
        assert_eq!(nodes.len(), 2);
        for (disabled, node) in nodes.iter() {
            assert_eq!(node.is_disabled(), *disabled, "disabled {disabled}");
        }
    }
}
