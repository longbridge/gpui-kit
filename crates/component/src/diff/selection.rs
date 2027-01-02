//! Bridge the virtualized code surface to Base's window text selection.
//! Content keys are exact source offsets, so copying does not depend on which
//! rows are still painted when the gesture ends.
use std::{
    cell::{Cell, RefCell},
    collections::BTreeSet,
    ops::Range,
    rc::Rc,
};

use gpui::{
    AnyElement, App, Bounds, Element, ElementId, GlobalElementId, HighlightStyle, Hitbox,
    HitboxBehavior, InspectorElementId, LayoutId, ListState, Modifiers, MouseButton,
    MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels, Point, ScrollHandle, StyledText,
    TextLayout, Window, px,
};
use gpui_base::{
    ScrollbarHandle, TextSelectionHandle, TextSelectionRegistration, TextSelectionRun,
};
use unicode_bidi::{BidiClass, bidi_class};

use super::{
    DiffFile, DiffLinePosition, DiffSide, DiffTextPosition, TextHoverHandler,
    state::{decode_key, encode_key},
};

pub(crate) struct CodeRun {
    file: usize,
    side: DiffSide,
    line_ix: usize,
    display_range: Range<usize>,
    layout: TextLayout,
    bounds: Bounds<Pixels>,
    visible: Bounds<Pixels>,
    document: DiffFile,
}

#[derive(Default)]
pub(crate) struct SelectionGeometry {
    bounds: Bounds<Pixels>,
    scroll_offset: Point<Pixels>,
    multi_click: Cell<Option<(usize, Point<Pixels>, bool)>>,
    /// What the text hover handler heard last, so it only hears changes.
    text_hover: RefCell<Option<(Option<DiffTextPosition>, Modifiers)>>,
    runs: Vec<CodeRun>,
}

impl SelectionGeometry {
    pub fn clear(&mut self) {
        self.runs.clear();
    }

    /// The hover to report when the modifiers become `modifiers` with the
    /// pointer at rest at `point`: the character there now, since the rows
    /// may have scrolled under it. `None` when the pointer was last heard
    /// off the text or nothing changed.
    pub fn text_hover_after(
        &self,
        point: Point<Pixels>,
        modifiers: Modifiers,
    ) -> Option<Option<DiffTextPosition>> {
        let mut heard = self.text_hover.borrow_mut();
        let (Some(_), before) = heard.as_ref()? else {
            return None;
        };
        if *before == modifiers {
            return None;
        }
        let hit = self.text_at(point);
        *heard = Some((hit.clone(), modifiers));
        Some(hit)
    }

    /// Where each painted run of `side`'s line `line_ix` sits.
    #[cfg(test)]
    pub fn run_bounds(&self, side: DiffSide, line_ix: usize) -> Vec<Bounds<Pixels>> {
        self.runs
            .iter()
            .filter(|run| run.side == side && run.line_ix == line_ix)
            .map(|run| run.bounds)
            .collect()
    }

    /// The character painted at `point`, in window coordinates. Unlike
    /// [`Self::key_at`] it never snaps to the nearest text: a pointer past
    /// a line's end is over no character.
    pub fn text_at(&self, point: Point<Pixels>) -> Option<DiffTextPosition> {
        let run = self.runs.iter().find(|run| run.visible.contains(&point))?;
        let ix = run.display_range.start + run.layout.index_for_position(point).ok()?;
        let line = &run.document.lines(run.side)[run.line_ix];
        (ix < line.display().len()).then(|| {
            DiffTextPosition::new(
                DiffLinePosition::new(
                    run.document.path().clone(),
                    run.side,
                    run.document.line_number(run.side, run.line_ix),
                ),
                line.source_offset(ix),
                line.text().clone(),
            )
        })
    }

    /// The widest painted source line, measured from its first text run.
    pub fn painted_width(&self) -> Pixels {
        self.runs
            .iter()
            .fold((None, px(0.), px(0.)), |(previous, left, widest), run| {
                let key = (run.file, run.side, run.line_ix);
                let left = if previous == Some(key) {
                    left
                } else {
                    run.bounds.left()
                };
                (Some(key), left, widest.max(run.bounds.right() - left))
            })
            .2
    }
    pub fn key_at(&self, point: Point<Pixels>, side: Option<DiffSide>) -> Option<u64> {
        if let Some((count, position, cursor)) = self.multi_click.get() {
            let run = self.run_at(position, None)?;
            let line = &run.document.lines(run.side)[run.line_ix];
            let ix = run.display_range.start
                + run
                    .layout
                    .index_for_position(position)
                    .unwrap_or_else(|ix| ix);
            let range = if count >= 3 {
                0..line.display().len()
            } else {
                word_range(line.display(), ix)?
            };
            self.multi_click
                .set((!cursor).then_some((count, position, true)));
            return Some(encode_key(
                run.file,
                run.side,
                line.source().start
                    + line.source_offset(if cursor { range.end } else { range.start }),
            ));
        }
        let point = point + self.bounds.origin + self.scroll_offset;
        let run = self.run_at(point, side)?;
        let ix =
            run.display_range.start + run.layout.index_for_position(point).unwrap_or_else(|ix| ix);
        let line = &run.document.lines(run.side)[run.line_ix];
        Some(encode_key(
            run.file,
            run.side,
            line.source().start + line.source_offset(ix),
        ))
    }

    fn run_at(&self, point: Point<Pixels>, side: Option<DiffSide>) -> Option<&CodeRun> {
        let side = side.or_else(|| {
            self.runs
                .iter()
                .min_by(|a, b| {
                    distance_to_bounds(point, a.visible)
                        .total_cmp(&distance_to_bounds(point, b.visible))
                })
                .map(|run| run.side)
        })?;
        self.runs
            .iter()
            .filter(|run| run.side == side)
            .min_by(|a, b| {
                line_distance(point, a.visible)
                    .cmp(&line_distance(point, b.visible))
                    .then_with(|| {
                        distance_to_bounds(point, a.visible)
                            .total_cmp(&distance_to_bounds(point, b.visible))
                    })
            })
    }
}

/// Prefer the half-open line band before proximity. Multi-click endpoints are
/// positioned at the line top, shared with the preceding line's bottom.
pub(super) fn line_distance(point: Point<Pixels>, bounds: Bounds<Pixels>) -> (bool, u32) {
    let outside = point.y < bounds.top() || point.y >= bounds.bottom();
    let distance: f32 = (point.y - bounds.center().y).abs().into();
    (outside, distance.to_bits())
}

pub(super) fn clip_highlight(range: Range<usize>, chunk: &Range<usize>) -> Option<Range<usize>> {
    let start = range.start.max(chunk.start);
    let end = range.end.min(chunk.end);
    (start < end).then(|| start - chunk.start..end - chunk.start)
}

/// One character's role in a native word selection, as
/// `gpui_base::text_boundary` classifies it: word and whitespace runs
/// connect, a newline or punctuation never does.
#[derive(Clone, Copy)]
enum WordKind {
    Word,
    Whitespace,
    Break,
}

fn word_kind(character: char) -> WordKind {
    if is_word_character(character) {
        WordKind::Word
    } else if character.is_whitespace() && !matches!(character, '\n' | '\r') {
        WordKind::Whitespace
    } else {
        WordKind::Break
    }
}

/// The characters Base joins into one word.
///
/// Scripts are listed one by one rather than taken from
/// `char::is_alphanumeric`, which would also join runs of CJK ideographs that
/// have no spaces to break on. Hebrew, Arabic and Korean do separate words
/// with spaces, so their letters, digits and combining marks are words.
fn is_word_character(character: char) -> bool {
    let hebrew_or_arabic = matches!(
        character,
        '\u{0590}'..='\u{05FF}'
            | '\u{0600}'..='\u{06FF}'
            | '\u{0750}'..='\u{077F}'
            | '\u{0870}'..='\u{08FF}'
            | '\u{FB1D}'..='\u{FB4F}'
            | '\u{FB50}'..='\u{FDFF}'
            | '\u{FE70}'..='\u{FEFF}'
            | '\u{10EC0}'..='\u{10EFF}'
    ) && (character.is_alphanumeric()
        || bidi_class(character) == BidiClass::NSM);

    // Match Base's Devanagari words, including spacing vowel signs and
    // non-spacing marks, but leave punctuation such as the danda separate.
    let devanagari = matches!(character, '\u{0900}'..='\u{097F}')
        && (character.is_alphanumeric()
            || bidi_class(character) == BidiClass::NSM
            || matches!(character, '\u{0903}' | '\u{093B}' | '\u{093E}'..='\u{0940}' | '\u{0949}'..='\u{094C}' | '\u{094E}'..='\u{094F}'));

    // Greek and Greek Extended letters, digits and combining marks. Their
    // punctuation, such as the Greek question mark, still breaks words.
    let greek = matches!(character, '\u{0370}'..='\u{03FF}' | '\u{1F00}'..='\u{1FFF}')
        && (character.is_alphanumeric() || bidi_class(character) == BidiClass::NSM);

    // Latin and Cyrillic letters and combining marks. Their signs, such as
    // `×` and `÷`, still break words.
    let latin_or_cyrillic = matches!(
        character,
        '\u{00C0}'..='\u{024F}'
            | '\u{0400}'..='\u{04FF}'
            | '\u{1E00}'..='\u{1EFF}'
            | '\u{0300}'..='\u{036F}'
    ) && (character.is_alphanumeric()
        || bidi_class(character) == BidiClass::NSM);

    character == '_'
        || character.is_ascii_alphanumeric()
        || latin_or_cyrillic
        || hebrew_or_arabic
        || devanagari
        || greek
        || matches!(
            character,
            '\u{1100}'..='\u{11FF}' | '\u{3130}'..='\u{318F}' | '\u{AC00}'..='\u{D7A3}'
        )
}

/// Match Base's bounded native word selection across rendering chunks.
///
/// Classification and the 128-character flank bound follow
/// `gpui_base::text_boundary`, so a double-click selects the same text in a
/// diff as it does in an input or a text view.
pub(super) fn word_range(text: &str, mut offset: usize) -> Option<Range<usize>> {
    offset = offset.min(text.len());
    while !text.is_char_boundary(offset) {
        offset -= 1;
    }
    if offset == text.len() {
        // A click past the last character selects the word ending there, as
        // Base does for a word or number that ends a right-to-left paragraph.
        let last = text
            .chars()
            .next_back()
            .filter(|character| !matches!(character, '\n' | '\r'))?;
        offset -= last.len_utf8();
    }
    let character = text[offset..].chars().next()?;
    let kind = word_kind(character);
    let connects = |character: &char| {
        matches!(
            (kind, word_kind(*character)),
            (WordKind::Word, WordKind::Word) | (WordKind::Whitespace, WordKind::Whitespace)
        )
    };
    let start = text[..offset]
        .chars()
        .rev()
        .take(128)
        .take_while(connects)
        .fold(offset, |offset, character| offset - character.len_utf8());
    let end = offset + character.len_utf8();
    let end = text[end..]
        .chars()
        .take(128)
        .take_while(connects)
        .fold(end, |offset, character| offset + character.len_utf8());
    Some(start..end)
}

fn distance_to_bounds(point: Point<Pixels>, bounds: Bounds<Pixels>) -> f32 {
    let dx: f32 = (bounds.left() - point.x)
        .max(point.x - bounds.right())
        .max(gpui::px(0.))
        .into();
    let dy: f32 = (bounds.top() - point.y)
        .max(point.y - bounds.bottom())
        .max(gpui::px(0.))
        .into();
    dx * dx + dy * dy
}

/// The native text selection as a source range within one side of one file.
pub(crate) fn selected_source_range(
    selection: &TextSelectionHandle,
    cx: &App,
) -> Option<(usize, DiffSide, Range<usize>)> {
    let snapshot = selection.snapshot(cx)?;
    let entity = Some(selection.entity_id());
    if snapshot.anchor().entity_id() != entity || snapshot.cursor().entity_id() != entity {
        return None;
    }
    let (file, side, anchor) = decode_key(snapshot.anchor().content_key()?.value());
    let (other_file, other_side, cursor) = decode_key(snapshot.cursor().content_key()?.value());
    (file == other_file && side == other_side && anchor != cursor).then_some((
        file,
        side,
        anchor.min(cursor)..anchor.max(cursor),
    ))
}

pub(crate) struct CodeText {
    id: ElementId,
    document: DiffFile,
    file: usize,
    side: DiffSide,
    line_ix: usize,
    range: Range<usize>,
    highlights: Vec<(Range<usize>, HighlightStyle)>,
    selection: TextSelectionHandle,
    geometry: Rc<RefCell<SelectionGeometry>>,
    styled_text: Option<StyledText>,
}

impl CodeText {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        id: ElementId,
        document: DiffFile,
        file: usize,
        side: DiffSide,
        line_ix: usize,
        range: Range<usize>,
        highlights: Vec<(Range<usize>, HighlightStyle)>,
        selection: TextSelectionHandle,
        geometry: Rc<RefCell<SelectionGeometry>>,
    ) -> Self {
        Self {
            id,
            document,
            file,
            side,
            line_ix,
            range,
            highlights,
            selection,
            geometry,
            styled_text: None,
        }
    }
}

impl Element for CodeText {
    type RequestLayoutState = ();
    type PrepaintState = ();
    fn id(&self) -> Option<ElementId> {
        Some(self.id.clone())
    }
    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }
    fn request_layout(
        &mut self,
        id: Option<&GlobalElementId>,
        inspector: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        let line = &self.document.lines(self.side)[self.line_ix];
        let mut layers = self.highlights.clone();
        if let Some((file, side, range)) = selected_source_range(&self.selection, cx)
            && file == self.file
            && side == self.side
        {
            let start = range.start.max(line.source().start);
            let end = range.end.min(line.content_end());
            if start < end {
                layers.push((
                    line.display_range(start - line.source().start..end - line.source().start),
                    HighlightStyle {
                        background_color: Some(crate::ActiveTheme::theme(cx).selection),
                        ..Default::default()
                    },
                ));
            }
        }
        let layers = layers
            .into_iter()
            .filter_map(|(range, style)| {
                clip_highlight(range, &self.range).map(|range| (range, style))
            })
            .collect();
        let text = line.chunk_text(&self.range);
        self.styled_text =
            Some(StyledText::new(text).with_highlights(merge_highlights(self.range.len(), layers)));
        self.styled_text
            .as_mut()
            .unwrap()
            .request_layout(id, inspector, window, cx)
    }
    fn prepaint(
        &mut self,
        id: Option<&GlobalElementId>,
        inspector: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        let text = self.styled_text.as_mut().unwrap();
        text.prepaint(id, inspector, bounds, &mut (), window, cx);
        self.geometry.borrow_mut().runs.push(CodeRun {
            file: self.file,
            side: self.side,
            line_ix: self.line_ix,
            display_range: self.range.clone(),
            layout: text.layout().clone(),
            bounds,
            visible: bounds.intersect(&window.content_mask().bounds),
            document: self.document.clone(),
        });
    }
    fn paint(
        &mut self,
        id: Option<&GlobalElementId>,
        inspector: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        self.styled_text.as_mut().unwrap().paint(
            id,
            inspector,
            bounds,
            &mut (),
            &mut (),
            window,
            cx,
        );
    }
}

/// Later layers override only their specified fields, preserving syntax color
/// when inline and selection backgrounds overlap it.
pub(crate) fn merge_highlights(
    len: usize,
    layers: Vec<(Range<usize>, HighlightStyle)>,
) -> Vec<(Range<usize>, HighlightStyle)> {
    // Sweep range edges while retaining precedence separately for each field.
    // Syntax token counts can grow with a line; never rescan all layers per edge.
    let mut events = Vec::with_capacity(layers.len() * 2 + 2);
    for (ix, (range, _)) in layers.iter().enumerate() {
        let start = range.start.min(len);
        let end = range.end.min(len);
        if start < end {
            events.push((start, ix, true));
            events.push((end, ix, false));
        }
    }
    events.sort_unstable();
    let mut active: [BTreeSet<usize>; 7] = Default::default();
    let mut output = Vec::with_capacity(events.len() + 1);
    let mut position = 0;
    let mut event_ix = 0;
    while position < len {
        while event_ix < events.len() && events[event_ix].0 == position {
            let (_, ix, entering) = events[event_ix];
            let style = &layers[ix].1;
            let specified = [
                style.color.is_some(),
                style.background_color.is_some(),
                style.font_weight.is_some(),
                style.font_style.is_some(),
                style.underline.is_some(),
                style.strikethrough.is_some(),
                style.fade_out.is_some(),
            ];
            for (field, specified) in specified.into_iter().enumerate() {
                if specified {
                    if entering {
                        active[field].insert(ix);
                    } else {
                        active[field].remove(&ix);
                    }
                }
            }
            event_ix += 1;
        }
        let end = events.get(event_ix).map_or(len, |event| event.0);
        let mut style = HighlightStyle::default();
        macro_rules! resolve {
            ($field:ident, $ix:expr) => {
                if let Some(ix) = active[$ix].last() {
                    style.$field = layers[*ix].1.$field;
                }
            };
        }
        resolve!(color, 0);
        resolve!(background_color, 1);
        resolve!(font_weight, 2);
        resolve!(font_style, 3);
        resolve!(underline, 4);
        resolve!(strikethrough, 5);
        resolve!(fade_out, 6);
        output.push((position..end, style));
        position = end;
    }
    output
}

pub(crate) struct SelectionLayer {
    child: AnyElement,
    scroll: ListState,
    horizontal: ScrollHandle,
    selection: TextSelectionHandle,
    geometry: Rc<RefCell<SelectionGeometry>>,
    on_text_hover: Option<TextHoverHandler>,
}

impl SelectionLayer {
    pub fn new(
        child: AnyElement,
        scroll: ListState,
        horizontal: ScrollHandle,
        selection: TextSelectionHandle,
        geometry: Rc<RefCell<SelectionGeometry>>,
        on_text_hover: Option<TextHoverHandler>,
    ) -> Self {
        Self {
            child,
            scroll,
            horizontal,
            selection,
            geometry,
            on_text_hover,
        }
    }
}

impl Element for SelectionLayer {
    type RequestLayoutState = ();
    type PrepaintState = Hitbox;
    fn id(&self) -> Option<ElementId> {
        Some(ElementId::NamedInteger(
            "diff-selection".into(),
            self.selection.entity_id().as_u64(),
        ))
    }
    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }
    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        (self.child.request_layout(window, cx), ())
    }
    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) -> Hitbox {
        {
            let mut geometry = self.geometry.borrow_mut();
            geometry.clear();
            geometry.bounds = bounds;
        }
        // This participant's hitbox is behind its child disclosures and gutters.
        let hitbox = window.insert_hitbox(bounds, HitboxBehavior::Normal);
        self.child.prepaint(window, cx);
        let mut offset = ScrollbarHandle::offset(&self.scroll);
        offset.x = self.horizontal.offset().x;
        self.geometry.borrow_mut().scroll_offset = offset;
        let text_bounds = self
            .geometry
            .borrow()
            .runs
            .iter()
            .map(|run| run.visible)
            .collect();
        self.selection.register(
            TextSelectionRegistration::new(hitbox.clone(), bounds)
                .with_scroll_offset(offset)
                .with_text_bounds(text_bounds)
                .with_rendered_element(&self.selection, window, cx),
            window,
            cx,
        );
        hitbox
    }
    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut (),
        hitbox: &mut Hitbox,
        window: &mut Window,
        cx: &mut App,
    ) {
        if let Some(handler) = self.on_text_hover.clone() {
            let report = {
                let geometry = self.geometry.clone();
                let hitbox = hitbox.clone();
                move |point: Point<Pixels>,
                      modifiers: Modifiers,
                      window: &mut Window,
                      cx: &mut App| {
                    let hit = hitbox
                        .is_hovered(window)
                        .then(|| geometry.borrow().text_at(point))
                        .flatten();
                    let heard = Some((hit, modifiers));
                    // The borrows end before the handler runs: it may
                    // repaint, which rebuilds the geometry.
                    if *geometry.borrow().text_hover.borrow() == heard {
                        return;
                    }
                    geometry.borrow().text_hover.replace(heard.clone());
                    handler(
                        heard.and_then(|(hit, _)| hit).as_ref(),
                        modifiers,
                        window,
                        cx,
                    );
                }
            };
            window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
                if phase.bubble() {
                    report(event.position, event.modifiers, window, cx);
                }
            });
        }
        let runs = self
            .geometry
            .borrow()
            .runs
            .iter()
            .map(|run| {
                let text = run.document.lines(run.side)[run.line_ix].chunk_text(&run.display_range);
                TextSelectionRun::new(text, run.layout.clone(), run.visible).with_document_order(
                    encode_key(
                        run.file,
                        run.side,
                        run.document.lines(run.side)[run.line_ix].source().start
                            + run.document.lines(run.side)[run.line_ix]
                                .source_offset(run.display_range.start),
                    ),
                )
            })
            .collect::<Vec<_>>();
        self.selection.update_runs(&runs, cx);
        window.on_mouse_event({
            let geometry = self.geometry.clone();
            move |event: &MouseDownEvent, phase, _, _| {
                if phase.capture() && event.button == MouseButton::Left {
                    geometry
                        .borrow()
                        .multi_click
                        .set((event.click_count >= 2).then_some((
                            event.click_count,
                            event.position,
                            false,
                        )));
                }
            }
        });
        window.on_mouse_event({
            let geometry = self.geometry.clone();
            move |_: &MouseMoveEvent, phase, _, _| {
                if phase.capture() {
                    geometry.borrow().multi_click.set(None);
                }
            }
        });
        window.on_mouse_event({
            let geometry = self.geometry.clone();
            move |_: &MouseUpEvent, phase, _, _| {
                if phase.capture() {
                    geometry.borrow().multi_click.set(None);
                }
            }
        });
        self.child.paint(window, cx);
    }
}
