use gpui_kit::component::{
    ActiveTheme as _, Sizable as _, Size, StyledExt, calendar,
    date_picker::{DatePicker, DatePickerEvent, DatePickerState, DateRangePreset},
    time_field::{HourCycle, TimePrecision},
    v_flex,
};
use gpui_kit::{
    App, AppContext, Context, Entity, Focusable, InteractiveElement, IntoElement,
    ParentElement as _, Render, SharedString, Styled as _, Subscription, Window, div, px,
};
use jiff::{ToSpan as _, civil};
use rust_i18n::t;

use crate::{ChangeStorySize, section, story_toolbar};

fn format_date_range(value: calendar::Date, locale: &str) -> SharedString {
    let month = |date: civil::Date| match locale {
        "fr" => {
            // Reuse the Story's own calendar labels, lowercase within a date.
            let key = date
                .strftime("gpui_component.Calendar.month.%B")
                .to_string();
            t!(key, locale = locale).to_lowercase()
        }
        "zh-CN" | "zh-HK" => date.month().to_string(),
        _ => date.strftime("%b").to_string(),
    };
    let day_number = |date: civil::Date| {
        if locale == "fr" && date.day() == 1 {
            "1er".to_owned()
        } else {
            date.day().to_string()
        }
    };
    let date = |day: civil::Date| {
        t!(
            "date_picker.date",
            locale = locale,
            month = month(day),
            day = day_number(day),
            year = day.year()
        )
    };

    match value {
        calendar::Date::Single(Some(day)) => date(day),
        calendar::Date::Range(Some(start), Some(end)) if start == end => date(start),
        calendar::Date::Range(Some(start), Some(end))
            if start.year() == end.year() && start.month() == end.month() =>
        {
            t!(
                "date_picker.same_month",
                locale = locale,
                month = month(start),
                start = day_number(start),
                end = day_number(end),
                year = start.year()
            )
        }
        calendar::Date::Range(Some(start), Some(end)) => t!(
            "date_picker.range",
            locale = locale,
            start = date(start),
            end = date(end)
        ),
        _ => return SharedString::default(),
    }
    .into()
}

pub struct DatePickerStory {
    date_picker: Entity<DatePickerState>,
    date_picker_small: Entity<DatePickerState>,
    date_picker_large: Entity<DatePickerState>,
    data_picker_custom: Entity<DatePickerState>,
    date_picker_value: Option<String>,
    date_range_picker: Entity<DatePickerState>,
    default_range_mode_picker: Entity<DatePickerState>,
    birthday_picker: Entity<DatePickerState>,
    without_appearance_picker: Entity<DatePickerState>,
    date_time_picker: Entity<DatePickerState>,
    date_time_second_picker: Entity<DatePickerState>,
    date_time_12h_picker: Entity<DatePickerState>,
    date_time_value: Option<String>,
    size: Size,
    _subscriptions: Vec<Subscription>,
}

impl super::Story for DatePickerStory {
    fn title() -> &'static str {
        "DatePicker"
    }

    fn description() -> &'static str {
        "A date picker to select a date or date range."
    }

    fn new_view(window: &mut Window, cx: &mut App) -> Entity<impl Render> {
        Self::view(window, cx)
    }
}

impl DatePickerStory {
    pub fn view(window: &mut Window, cx: &mut App) -> Entity<Self> {
        cx.new(|cx| Self::new(window, cx))
    }

    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let now = jiff::ZonedDateTime::now().date();
        let date_picker = cx.new(|cx| {
            let mut picker = DatePickerState::new(window, cx).disabled_matcher(vec![0, 6]);
            picker.set_date(now, window, cx);
            picker
        });
        let date_picker_large = cx.new(|cx| {
            let mut picker = DatePickerState::new(window, cx)
                .date_format("%Y-%m-%d")
                .disabled_matcher(calendar::Matcher::range(
                    Some(now),
                    now.checked_add(7.days()).ok(),
                ));
            picker.set_date(now.checked_sub(1.day()).unwrap_or_default(), window, cx);
            picker
        });
        let date_picker_small = cx.new(|cx| {
            let mut picker = DatePickerState::new(window, cx).disabled_matcher(
                calendar::Matcher::interval(Some(now), now.checked_add(5.days()).ok()),
            );
            picker.set_date(now, window, cx);
            picker
        });
        let data_picker_custom = cx.new(|cx| {
            let mut picker = DatePickerState::new(window, cx)
                .disabled_matcher(calendar::Matcher::custom(|date| date.day() <= 5));
            picker.set_date(now, window, cx);
            picker
        });
        let date_range_picker = cx.new(|cx| {
            let mut picker = DatePickerState::range(window, cx)
                .date_formatter(|value| format_date_range(value.date(), &rust_i18n::locale()));
            picker.set_date((now, now + 4.days()), window, cx);
            picker
        });

        let default_range_mode_picker = cx.new(|cx| DatePickerState::range(window, cx));

        let birthday_picker = cx.new(|cx| {
            let mut picker = DatePickerState::new(window, cx);
            picker.set_year_range((1927, i32::from(now.year()) + 1), cx);
            picker
        });

        let without_appearance_picker = cx.new(|cx| DatePickerState::new(window, cx));

        let date_time_picker = cx.new(|cx| {
            let mut picker = DatePickerState::new(window, cx).time_precision(TimePrecision::Minute);
            picker.set_date_time(jiff::ZonedDateTime::now().datetime(), window, cx);
            picker
        });
        let date_time_second_picker = cx.new(|cx| {
            DatePickerState::new(window, cx)
                .time_precision(TimePrecision::Second)
                .default_time(civil::time(9, 0, 0, 0))
        });
        let date_time_12h_picker = cx.new(|cx| {
            DatePickerState::new(window, cx)
                .time_precision(TimePrecision::Minute)
                .hour_cycle(HourCycle::H12)
                .default_time(civil::time(9, 0, 0, 0))
        });

        let _subscriptions = vec![
            cx.subscribe(&date_picker, |this, _, ev, _| match ev {
                DatePickerEvent::Change(date) => {
                    this.date_picker_value = date.format("%Y-%m-%d").map(|s| s.to_string());
                }
            }),
            cx.subscribe(&date_range_picker, |this, _, ev, _| match ev {
                DatePickerEvent::Change(date) => {
                    this.date_picker_value = date.format("%Y-%m-%d").map(|s| s.to_string());
                }
            }),
            cx.subscribe(&default_range_mode_picker, |this, _, ev, _| match ev {
                DatePickerEvent::Change(date) => {
                    this.date_picker_value = date.format("%Y-%m-%d").map(|s| s.to_string());
                }
            }),
            cx.subscribe(&date_time_picker, |this, _, ev, _| match ev {
                DatePickerEvent::Change(value) => {
                    this.date_time_value = value.format("%Y-%m-%d %H:%M:%S").map(|s| s.to_string());
                }
            }),
            cx.subscribe(&date_time_second_picker, |this, _, ev, _| match ev {
                DatePickerEvent::Change(value) => {
                    this.date_time_value = value.format("%Y-%m-%d %H:%M:%S").map(|s| s.to_string());
                }
            }),
            cx.subscribe(&date_time_12h_picker, |this, _, ev, _| match ev {
                DatePickerEvent::Change(value) => {
                    this.date_time_value = value.format("%Y-%m-%d %H:%M:%S").map(|s| s.to_string());
                }
            }),
        ];

        Self {
            date_picker,
            date_picker_large,
            date_picker_small,
            data_picker_custom,
            date_range_picker,
            default_range_mode_picker,
            birthday_picker,
            without_appearance_picker,
            date_time_picker,
            date_time_second_picker,
            date_time_12h_picker,
            date_time_value: None,
            size: Size::Medium,
            date_picker_value: None,
            _subscriptions,
        }
    }
}

impl Focusable for DatePickerStory {
    fn focus_handle(&self, cx: &gpui_kit::App) -> gpui_kit::FocusHandle {
        self.date_picker.focus_handle(cx)
    }
}

impl Render for DatePickerStory {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let today = jiff::ZonedDateTime::now().date();
        let presets = vec![
            DateRangePreset::single("Yesterday", today - 1.day()),
            DateRangePreset::single("Last Week", today - 1.week()),
            DateRangePreset::single("Last Month", today - 30.days()),
        ];
        let range_presets = vec![
            DateRangePreset::range("Last 7 Days", today - 7.days(), today),
            DateRangePreset::range("Last 14 Days", today - 14.days(), today),
            DateRangePreset::range("Last 30 Days", today - 30.days(), today),
            DateRangePreset::range("Last 90 Days", today - 90.days(), today),
        ];

        v_flex()
            .gap_3()
            .on_action(cx.listener(|this, action: &ChangeStorySize, _, cx| {
                this.size = action.0;
                cx.notify();
            }))
            .child(story_toolbar(self.size))
            .child(
                section("Default")
                    .description("Single-date selection with presets and clear action.")
                    .w_128()
                    .v_flex()
                    .gap_3()
                    .child(
                        DatePicker::new(&self.date_picker)
                            .with_size(self.size)
                            .w(px(280.))
                            .cleanable(true)
                            .presets(presets),
                    )
                    .child(
                        div()
                            .text_sm()
                            .text_color(cx.theme().muted_foreground)
                            .child(format!("Value: {:?}", self.date_picker_value)),
                    ),
            )
            .child(
                section("Date and time")
                    .description(
                        "Edit the time of day below the calendar; changes apply as you make them.",
                    )
                    .w_128()
                    .v_flex()
                    .gap_3()
                    .child(
                        DatePicker::new(&self.date_time_picker)
                            .with_size(self.size)
                            .w(px(280.)),
                    )
                    .child(
                        DatePicker::new(&self.date_time_second_picker)
                            .with_size(self.size)
                            .w(px(280.))
                            .placeholder("With seconds")
                            .cleanable(true),
                    )
                    .child(
                        DatePicker::new(&self.date_time_12h_picker)
                            .with_size(self.size)
                            .w(px(280.))
                            .placeholder("12-hour clock")
                            .cleanable(true),
                    )
                    .child(
                        div()
                            .text_sm()
                            .text_color(cx.theme().muted_foreground)
                            .child(format!("Value: {:?}", self.date_time_value)),
                    ),
            )
            .child(
                section("Disabled dates")
                    .description("Matchers can block intervals, ranges, or custom dates.")
                    .w_128()
                    .v_flex()
                    .gap_3()
                    .child(
                        DatePicker::new(&self.date_picker_small)
                            .with_size(self.size)
                            .w(px(280.)),
                    )
                    .child(
                        DatePicker::new(&self.date_picker_large)
                            .with_size(self.size)
                            .w(px(280.)),
                    )
                    .child(
                        DatePicker::new(&self.data_picker_custom)
                            .with_size(self.size)
                            .w(px(280.)),
                    ),
            )
            .child(
                section("Date range")
                    .description("Two months with range presets and a compact range format.")
                    .w_128()
                    .child(
                        DatePicker::new(&self.date_range_picker)
                            .with_size(self.size)
                            .accessibility_label("Date range")
                            .w(px(400.))
                            .number_of_months(2)
                            .cleanable(true)
                            .presets(range_presets.clone()),
                    ),
            )
            .child(
                section("Empty range")
                    .description("Empty range with presets.")
                    .w_128()
                    .child(
                        DatePicker::new(&self.default_range_mode_picker)
                            .with_size(self.size)
                            .w(px(280.))
                            .placeholder("Range mode picker")
                            .cleanable(true)
                            .presets(range_presets),
                    ),
            )
            .child(
                section("Year range")
                    .description("Custom year range.")
                    .w_128()
                    .child(
                        DatePicker::new(&self.birthday_picker)
                            .with_size(self.size)
                            .w(px(280.))
                            .number_of_months(1)
                            .cleanable(true)
                            .placeholder("Select birthday"),
                    ),
            )
            .child(
                section("Custom style")
                    .description("Appearance-free input.")
                    .w_128()
                    .child(
                        div().w(px(280.)).bg(cx.theme().secondary).child(
                            DatePicker::new(&self.without_appearance_picker)
                                .with_size(self.size)
                                .w(px(280.))
                                .appearance(false)
                                .placeholder("Without appearance"),
                        ),
                    ),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_date_ranges_in_the_selected_language() {
        let start = civil::date(2026, 2, 3);
        let range = |end| calendar::Date::Range(Some(start), Some(end));
        let same_day = range(start);
        assert_eq!(format_date_range(same_day, "en"), "Feb 3, 2026");
        assert_eq!(format_date_range(same_day, "fr"), "3 février 2026");
        let first = civil::date(2026, 2, 1);
        assert_eq!(
            format_date_range((first, first).into(), "fr"),
            "1er février 2026"
        );
        assert_eq!(
            format_date_range((first, start).into(), "fr"),
            "Du 1er au 3 février 2026"
        );

        let same_month = range(civil::date(2026, 2, 7));
        assert_eq!(format_date_range(same_month, "en"), "Feb 3 to 7, 2026");
        assert_eq!(
            format_date_range(same_month, "fr"),
            "Du 3 au 7 février 2026"
        );
        assert_eq!(format_date_range(same_month, "zh-CN"), "2026年2月3日至7日");

        assert_eq!(
            format_date_range(range(civil::date(2026, 3, 3)), "fr"),
            "Du 3 février 2026 au 3 mars 2026"
        );
        assert_eq!(
            format_date_range(range(civil::date(2027, 2, 3)), "en"),
            "Feb 3, 2026 to Feb 3, 2027"
        );
    }
}
