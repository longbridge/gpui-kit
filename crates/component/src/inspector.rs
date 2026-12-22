use std::{
    collections::{HashMap, HashSet},
    fmt::Write as _,
    rc::Rc,
    sync::OnceLock,
};

use anyhow::Result;
use gpui::{
    AnyElement, App, AppContext, Context, DivInspectorState, Entity, Inspector, InspectorElementId,
    InteractiveElement as _, IntoElement, KeyBinding, ParentElement as _, Refineable as _, Render,
    SharedString, StatefulInteractiveElement as _, StyleRefinement, Styled, Subscription, Task,
    Window, actions, div, inspector_reflection::FunctionReflection, prelude::FluentBuilder, px,
    rems,
};
use lsp_types::{
    CompletionItem, CompletionItemKind, CompletionResponse, CompletionTextEdit, Diagnostic,
    DiagnosticSeverity, Position, TextEdit,
};
use ropey::Rope;
use rust_i18n::t;

use crate::{
    ActiveTheme, IconName, Selectable, Sizable, TITLE_BAR_HEIGHT,
    alert::Alert,
    button::{Button, ButtonVariants},
    clipboard::Clipboard,
    description_list::DescriptionList,
    h_flex,
    input::{CompletionProvider, Editor, EditorState, InputEvent, RopeExt, TabSize},
    link::Link,
    scroll::ScrollableElement,
    tab::TabBar,
    tag::Tag,
    v_flex,
};

actions!(inspector, [ToggleInspector]);

/// Initialize the inspector and register the action to toggle it.
pub(crate) fn init(cx: &mut App) {
    cx.bind_keys(vec![
        #[cfg(target_os = "macos")]
        KeyBinding::new("cmd-alt-i", ToggleInspector, None),
        #[cfg(not(target_os = "macos"))]
        KeyBinding::new("ctrl-shift-i", ToggleInspector, None),
    ]);

    cx.on_action(|_: &ToggleInspector, cx| {
        let Some(active_window) = cx.active_window() else {
            return;
        };

        cx.defer(move |cx| {
            _ = active_window.update(cx, |_, window, cx| {
                window.toggle_inspector(cx);
            });
        });
    });

    cx.register_inspector_element(|window, cx| {
        let div_inspector = cx.new(|cx| DivInspector::new(window, cx));
        move |id, state: &DivInspectorState, window: &mut Window, cx: &mut App| {
            div_inspector.update(cx, |this, cx| {
                this.update_inspected_element(id, state.clone(), window, cx);
                this.render(window, cx).into_any_element()
            })
        }
    });

    cx.set_inspector_renderer(Box::new(render_inspector));
}

struct InspectorEditor {
    /// The input state for the editor.
    state: Entity<EditorState>,
    /// Error to display from parsing the input, or if serialization errors somehow occur.
    error: Option<SharedString>,
    /// Whether the editor is currently being edited.
    editing: bool,
}

pub struct DivInspector {
    inspector_id: Option<InspectorElementId>,
    inspector_state: Option<DivInspectorState>,
    rust_state: InspectorEditor,
    json_state: InspectorEditor,
    /// Initial style before any edits
    initial_style: StyleRefinement,
    /// Part of the initial style that could not be converted to Rust code
    unconvertible_style: StyleRefinement,
    _subscriptions: Vec<Subscription>,
}

impl DivInspector {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let lsp_provider = Rc::new(LspProvider {});

        let json_input_state = cx.new(|cx| {
            EditorState::new(window, cx)
                .language("json")
                .line_number(false)
        });

        let rust_input_state = cx.new(|cx| {
            EditorState::new(window, cx)
                .language("rust")
                .line_number(false)
                .tab_size(TabSize {
                    tab_size: 4,
                    hard_tabs: false,
                })
        });
        rust_input_state.update(cx, |state, cx| {
            state.lsp_mut().completion_provider = Some(lsp_provider.clone());
            cx.notify();
        });

        let _subscriptions = vec![
            cx.subscribe_in(
                &json_input_state,
                window,
                |this: &mut DivInspector, state, event: &InputEvent, window, cx| match event {
                    InputEvent::Change => {
                        let new_style = state.read(cx).value();
                        this.edit_json(new_style.as_str(), window, cx);
                    }
                    _ => {}
                },
            ),
            cx.subscribe_in(
                &rust_input_state,
                window,
                |this: &mut DivInspector, state, event: &InputEvent, window, cx| match event {
                    InputEvent::Change => {
                        let new_style = state.read(cx).value();
                        this.edit_rust(new_style.as_str(), window, cx);
                    }
                    _ => {}
                },
            ),
        ];

        let rust_state = InspectorEditor {
            state: rust_input_state,
            error: None,
            editing: false,
        };

        let json_state = InspectorEditor {
            state: json_input_state,
            error: None,
            editing: false,
        };

        Self {
            inspector_id: None,
            inspector_state: None,
            rust_state,
            json_state,
            initial_style: Default::default(),
            unconvertible_style: Default::default(),
            _subscriptions,
        }
    }

    pub fn update_inspected_element(
        &mut self,
        inspector_id: InspectorElementId,
        state: DivInspectorState,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Skip updating if the inspector ID hasn't changed
        if self.inspector_id.as_ref() == Some(&inspector_id) {
            return;
        }

        let initial_style = state.base_style.as_ref();
        self.initial_style = initial_style.clone();
        self.json_state.editing = false;
        self.update_json_from_style(initial_style, window, cx);
        self.rust_state.editing = false;
        let rust_style = self.update_rust_from_style(initial_style, window, cx);
        self.unconvertible_style = initial_style.subtract(&rust_style);
        self.inspector_id = Some(inspector_id);
        self.inspector_state = Some(state);
        cx.notify();
    }

    fn edit_json(&mut self, code: &str, window: &mut Window, cx: &mut Context<Self>) {
        if !self.json_state.editing {
            self.json_state.editing = true;
            return;
        }

        match serde_json::from_str::<StyleRefinement>(code) {
            Ok(new_style) => {
                self.json_state.error = None;
                self.rust_state.error = None;
                self.rust_state.editing = false;
                let rust_style = self.update_rust_from_style(&new_style, window, cx);
                self.unconvertible_style = new_style.subtract(&rust_style);
                self.update_element_style(new_style, window, cx);
            }
            Err(e) => {
                self.json_state.error = Some(e.to_string().trim_end().to_string().into());
                window.refresh();
            }
        }
    }

    fn edit_rust(&mut self, code: &str, window: &mut Window, cx: &mut Context<Self>) {
        if !self.rust_state.editing {
            self.rust_state.editing = true;
            return;
        }

        let (new_style, diagnostics) = rust_to_style(self.unconvertible_style.clone(), code);
        self.rust_state.state.update(cx, |state, cx| {
            if let Some(set) = state.diagnostics_mut() {
                set.clear();
                set.extend(diagnostics);
            }
            cx.notify();
        });
        self.json_state.error = None;
        self.json_state.editing = false;
        self.update_json_from_style(&new_style, window, cx);
        self.update_element_style(new_style, window, cx);
    }

    fn update_element_style(
        &self,
        style: StyleRefinement,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        window.with_inspector_state::<DivInspectorState, _>(
            self.inspector_id.as_ref(),
            cx,
            |state, _window| {
                if let Some(state) = state {
                    *state.base_style = style;
                }
            },
        );
        window.refresh();
    }

    fn reset_style(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.rust_state.editing = false;
        let rust_style = self.update_rust_from_style(&self.initial_style, window, cx);
        self.unconvertible_style = self.initial_style.subtract(&rust_style);
        self.json_state.editing = false;
        self.update_json_from_style(&self.initial_style, window, cx);
        if let Some(state) = self.inspector_state.as_mut() {
            *state.base_style = self.initial_style.clone();
        }
    }

    fn update_json_from_style(
        &self,
        style: &StyleRefinement,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.json_state.state.update(cx, |state, cx| {
            state.set_value(style_to_json(style), window, cx);
        });
    }

    fn update_rust_from_style(
        &self,
        style: &StyleRefinement,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> StyleRefinement {
        self.rust_state.state.update(cx, |state, cx| {
            let (rust_code, rust_style) = style_to_rust(style);
            state.set_value(rust_code, window, cx);
            rust_style
        })
    }
}

fn style_to_json(style: &StyleRefinement) -> String {
    serde_json::to_string_pretty(style).unwrap_or_else(|e| format!("{{ \"error\": \"{}\" }}", e))
}

struct StyleMethods {
    table: Vec<(Box<StyleRefinement>, FunctionReflection<StyleRefinement>)>,
    map: HashMap<&'static str, FunctionReflection<StyleRefinement>>,
}

impl StyleMethods {
    fn get() -> &'static Self {
        static STYLE_METHODS: OnceLock<StyleMethods> = OnceLock::new();
        STYLE_METHODS.get_or_init(|| {
            let table: Vec<_> = [
                gpui_base::styled_ext_reflection_methods::<StyleRefinement>(),
                gpui::styled_reflection::methods::<StyleRefinement>(),
            ]
            .into_iter()
            .flatten()
            .map(|method| (Box::new(method.invoke(StyleRefinement::default())), method))
            .collect();
            let map = table
                .iter()
                .map(|(_, method)| (method.name, method.clone()))
                .collect();

            Self { table, map }
        })
    }
}

fn style_to_rust(input_style: &StyleRefinement) -> (String, StyleRefinement) {
    let methods: Vec<_> = StyleMethods::get()
        .table
        .iter()
        .filter_map(|(style, method)| {
            if input_style.is_superset_of(style) {
                Some(method)
            } else {
                None
            }
        })
        .collect();
    let mut code = "fn build() -> Div {\n    div()\n".to_string();
    let mut style = StyleRefinement::default();
    for method in methods {
        let before_invoke = style.clone();
        style = method.invoke(style);
        if style != before_invoke {
            _ = write!(code, "        .{}()\n", method.name);
        }
    }
    code.push_str("}");
    (code, style)
}

fn rust_to_style(mut style: StyleRefinement, source: &str) -> (StyleRefinement, Vec<Diagnostic>) {
    let rope = Rope::from(source);
    let Some(begin) = source.find("div()").map(|i| i + "div()".len()) else {
        let start_pos = Position::new(0, 0);
        let end_pos = rope.offset_to_position(rope.len());

        return (
            style,
            vec![Diagnostic {
                range: lsp_types::Range::new(start_pos, end_pos),
                severity: Some(DiagnosticSeverity::ERROR),
                message: "expected `div()`".into(),
                ..Default::default()
            }],
        );
    };

    let mut methods = vec![];
    let mut offset = 0;
    let mut method_offset = 0;
    let mut method = String::new();
    for line in rope.iter_lines() {
        if line.to_string().trim().starts_with("//") {
            offset += line.len() + 1;
            continue;
        }

        for c in line.chars() {
            offset += c.len_utf8();
            if offset < begin {
                continue;
            }

            if c.is_ascii_alphanumeric() || c == '_' {
                method.push(c);
                method_offset = offset;
            } else {
                if !method.is_empty() {
                    methods.push((method_offset, method.clone()));
                }
                method.clear();
            }
        }

        // +1 \n
        offset += 1;
    }

    let mut diagnostics = vec![];
    let style_methods = StyleMethods::get();

    for (offset, method) in methods {
        match style_methods.map.get(method.as_str()) {
            Some(method_reflection) => style = method_reflection.invoke(style),
            None => {
                let message = format!("unknown method `{}`", method);
                let start = rope.offset_to_position(offset.saturating_sub(method.len()));
                let end = rope.offset_to_position(offset);
                let diagnostic = lsp_types::Diagnostic {
                    range: lsp_types::Range::new(start, end),
                    severity: Some(DiagnosticSeverity::ERROR),
                    message,
                    ..Default::default()
                };

                diagnostics.push(diagnostic);
            }
        }
    }

    (style, diagnostics)
}

#[derive(Clone, Debug, PartialEq)]
enum AccessibilityDetail {
    Description(SharedString),
    Value(SharedString),
    Placeholder(SharedString),
    Shortcut(SharedString),
    Expanded(bool),
    Selected(bool),
    Toggled(SharedString),
    Actions(SharedString),
}

#[derive(Clone, Debug, PartialEq)]
struct AccessibilityNode {
    accesskit_id: SharedString,
    depth: usize,
    role: SharedString,
    label: Option<SharedString>,
    focusable: bool,
    focused: bool,
    active_descendant: bool,
    focus_order: Option<usize>,
    picked: bool,
    details: Vec<AccessibilityDetail>,
    element_id: Option<SharedString>,
}

#[derive(Clone, Debug, PartialEq)]
struct AccessibilitySnapshot {
    nodes: Vec<AccessibilityNode>,
    picked_accesskit_id: Option<SharedString>,
    focused_accesskit_id: Option<SharedString>,
    focusable_count: usize,
    unlabeled_count: usize,
}

#[cfg(debug_assertions)]
fn is_inspector_view(view: Option<&str>) -> bool {
    matches!(
        view,
        Some(view)
            if view == std::any::type_name::<Inspector>()
                || view == std::any::type_name::<DivInspector>()
                || view == std::any::type_name::<AccessibilityInspector>()
    )
}

#[cfg(not(debug_assertions))]
fn is_inspector_view(_view: Option<&str>) -> bool {
    false
}

#[cfg(debug_assertions)]
fn picked_matcher(id: Option<&InspectorElementId>) -> Option<(String, u64)> {
    use std::hash::{BuildHasher, BuildHasherDefault, DefaultHasher};

    let id = id?;
    // An anonymous child built by the same helper can share its parent's
    // source and path. Only the first instance can own that node.
    if id.instance_id != 0 {
        return None;
    }

    // Both pinned GPUI backends hash GlobalElementId by writing the same
    // u64 as the AccessKit ID. A leaf ID alone can repeat in different
    // parents. Check the source too: anonymous divs inherit a parent's ID.
    let hasher = BuildHasherDefault::<DefaultHasher>::default();
    Some((
        id.path.source_location.to_string(),
        hasher.hash_one(&id.path.global_id),
    ))
}

#[cfg(not(debug_assertions))]
fn picked_matcher(_id: Option<&InspectorElementId>) -> Option<(String, u64)> {
    None
}

#[cfg(debug_assertions)]
fn matches_picked(node: &serde_json::Value, matcher: Option<&(String, u64)>) -> bool {
    use std::hash::{BuildHasher, BuildHasherDefault, DefaultHasher};

    let Some((source, path)) = matcher else {
        return false;
    };
    let hasher = BuildHasherDefault::<DefaultHasher>::default();
    node["source_location"] == source.as_str()
        && node["synthetic"] != true
        && node["accesskit_id"]
            .as_str()
            .and_then(|id| id.parse::<u64>().ok())
            .is_some_and(|id| hasher.hash_one(id) == *path)
}

#[cfg(not(debug_assertions))]
fn matches_picked(_node: &serde_json::Value, _matcher: Option<&(String, u64)>) -> bool {
    false
}

fn non_empty_str(value: &serde_json::Value) -> Option<SharedString> {
    value
        .as_str()
        .filter(|text| !text.trim().is_empty())
        .map(SharedString::from)
}

fn format_numeric(value: f64) -> String {
    if (value - value.round()).abs() < f64::EPSILON {
        format!("{}", value.round() as i64)
    } else {
        format!("{value}")
    }
}

fn extract_node_details(aria: &serde_json::Value) -> Vec<AccessibilityDetail> {
    let mut details = Vec::new();
    if let Some(description) = non_empty_str(&aria["description"]) {
        details.push(AccessibilityDetail::Description(description));
    }
    if let Some(value) = non_empty_str(&aria["value"]) {
        details.push(AccessibilityDetail::Value(value));
    } else if let Some(numeric) = aria["numeric_value"].as_f64() {
        let formatted = match (
            aria["min_numeric_value"].as_f64(),
            aria["max_numeric_value"].as_f64(),
        ) {
            (Some(min), Some(max)) => format!(
                "{} ({}–{})",
                format_numeric(numeric),
                format_numeric(min),
                format_numeric(max)
            ),
            _ => format_numeric(numeric),
        };
        details.push(AccessibilityDetail::Value(formatted.into()));
    }
    if let Some(placeholder) = non_empty_str(&aria["placeholder"]) {
        details.push(AccessibilityDetail::Placeholder(placeholder));
    }
    if let Some(shortcut) = non_empty_str(&aria["keyboard_shortcut"]) {
        details.push(AccessibilityDetail::Shortcut(shortcut));
    }
    if let Some(expanded) = aria["expanded"].as_bool() {
        details.push(AccessibilityDetail::Expanded(expanded));
    }
    if let Some(selected) = aria["selected"].as_bool() {
        details.push(AccessibilityDetail::Selected(selected));
    }
    if let Some(toggled) = non_empty_str(&aria["toggled"]) {
        details.push(AccessibilityDetail::Toggled(toggled));
    }
    if let Some(actions) = aria["on_action"].as_array() {
        let names: Vec<&str> = actions
            .iter()
            .filter_map(serde_json::Value::as_str)
            .collect();
        if !names.is_empty() {
            details.push(AccessibilityDetail::Actions(names.join(", ").into()));
        }
    }
    details
}

impl AccessibilityNode {
    #[cfg(all(test, debug_assertions))]
    fn read(window: &Window, id: &InspectorElementId) -> Option<Self> {
        AccessibilitySnapshot::read(window, Some(id))?
            .picked_node()
            .cloned()
    }

    fn is_unlabeled_control(&self) -> bool {
        if self.label.is_some() {
            return false;
        }
        if self.focusable && self.role.as_ref() != "Window" {
            return true;
        }
        matches!(
            self.role.as_ref(),
            "Button"
                | "CheckBox"
                | "Switch"
                | "RadioButton"
                | "Tab"
                | "Link"
                | "MenuItem"
                | "MenuItemCheckBox"
                | "MenuItemRadio"
                | "TextInput"
                | "MultilineTextInput"
                | "SearchInput"
                | "PasswordInput"
                | "ComboBox"
                | "Slider"
                | "SpinButton"
        )
    }

    fn is_focused_or_active(&self) -> bool {
        self.focused || self.active_descendant
    }

    fn details_list(&self, cx: &App) -> DescriptionList {
        let yes_no = |value: bool| {
            if value {
                t!("Inspector.yes")
            } else {
                t!("Inspector.no")
            }
        };

        let name_value: AnyElement = match &self.label {
            Some(label) => div().child(label.clone()).into_any_element(),
            None => div()
                .text_color(if self.is_unlabeled_control() {
                    cx.theme().warning
                } else {
                    cx.theme().muted_foreground
                })
                .child(t!("Inspector.unlabeled").into_owned())
                .into_any_element(),
        };

        let focusable_value: SharedString = match self.focus_order {
            Some(order) => format!("{} (#{order})", t!("Inspector.yes")).into(),
            None => yes_no(self.focusable).into_owned().into(),
        };

        let focused_value = if self.focused {
            t!("Inspector.yes").into_owned()
        } else if self.active_descendant {
            t!("Inspector.active_descendant").into_owned()
        } else {
            t!("Inspector.no").into_owned()
        };

        DescriptionList::new()
            .columns(1)
            .bordered(false)
            .small()
            .item(t!("Inspector.role").as_ref(), self.role.clone(), 1)
            .item(t!("Inspector.name").as_ref(), name_value, 1)
            .item(t!("Inspector.focusable").as_ref(), focusable_value, 1)
            .item(t!("Inspector.focused").as_ref(), focused_value, 1)
            .when_some(self.element_id.as_ref(), |this, element_id| {
                this.item(
                    t!("Inspector.element_id").as_ref(),
                    div()
                        .font_family(cx.theme().mono_font_family.clone())
                        .text_xs()
                        .child(element_id.clone())
                        .into_any_element(),
                    1,
                )
            })
            .map(|list| {
                self.details.iter().fold(list, |list, detail| match detail {
                    AccessibilityDetail::Description(value) => {
                        list.item(t!("Inspector.description").as_ref(), value.clone(), 1)
                    }
                    AccessibilityDetail::Value(value) => {
                        list.item(t!("Inspector.value").as_ref(), value.clone(), 1)
                    }
                    AccessibilityDetail::Placeholder(value) => {
                        list.item(t!("Inspector.placeholder").as_ref(), value.clone(), 1)
                    }
                    AccessibilityDetail::Shortcut(value) => {
                        list.item(t!("Inspector.shortcut").as_ref(), value.clone(), 1)
                    }
                    AccessibilityDetail::Expanded(value) => list.item(
                        t!("Inspector.expanded").as_ref(),
                        yes_no(*value).as_ref(),
                        1,
                    ),
                    AccessibilityDetail::Selected(value) => list.item(
                        t!("Inspector.selected").as_ref(),
                        yes_no(*value).as_ref(),
                        1,
                    ),
                    AccessibilityDetail::Toggled(value) => {
                        list.item(t!("Inspector.toggled").as_ref(), value.clone(), 1)
                    }
                    AccessibilityDetail::Actions(value) => {
                        list.item(t!("Inspector.actions").as_ref(), value.clone(), 1)
                    }
                })
            })
    }
}

struct AccessibilityTreeBuilder<'a> {
    nodes_map: &'a serde_json::Map<String, serde_json::Value>,
    gpui_focus: Option<&'a str>,
    active_descendant_focus: Option<&'a str>,
    matcher: Option<(String, u64)>,
    visited: HashSet<&'a str>,
    nodes: Vec<AccessibilityNode>,
    focusable_count: usize,
    unlabeled_count: usize,
    picked_accesskit_id: Option<SharedString>,
    gpui_focused_accesskit_id: Option<SharedString>,
    active_descendant_accesskit_id: Option<SharedString>,
}

impl<'a> AccessibilityTreeBuilder<'a> {
    fn visit(&mut self, key: &'a str, depth: usize) {
        if !self.visited.insert(key) {
            return;
        }
        let Some(node) = self.nodes_map.get(key) else {
            return;
        };
        if is_inspector_view(node["view"].as_str()) {
            return;
        }

        let aria = &node["aria"];
        let Some(role) = aria["role"].as_str() else {
            return;
        };
        let accesskit_id: SharedString = node["accesskit_id"]
            .as_str()
            .unwrap_or(key)
            .to_string()
            .into();
        let focusable = aria["on_action"]
            .as_array()
            .is_some_and(|actions| actions.iter().any(|action| action == "Focus"));
        let focused = self.gpui_focus == Some(key);
        let active_descendant = self.active_descendant_focus == Some(key);
        let is_picked = matches_picked(node, self.matcher.as_ref());
        let focus_order = if focusable {
            self.focusable_count += 1;
            Some(self.focusable_count)
        } else {
            None
        };

        let item = AccessibilityNode {
            accesskit_id: accesskit_id.clone(),
            depth,
            role: role.to_string().into(),
            label: non_empty_str(&aria["label"]),
            focusable,
            focused,
            active_descendant,
            focus_order,
            picked: is_picked,
            details: extract_node_details(aria),
            element_id: non_empty_str(&node["element_id"]),
        };

        if item.is_unlabeled_control() {
            self.unlabeled_count += 1;
        }
        if is_picked && self.picked_accesskit_id.is_none() {
            self.picked_accesskit_id = Some(accesskit_id.clone());
        }
        if focused {
            self.gpui_focused_accesskit_id = Some(accesskit_id.clone());
        }
        if active_descendant {
            self.active_descendant_accesskit_id = Some(accesskit_id);
        }

        self.nodes.push(item);

        if let Some(children) = node["children"].as_array() {
            for child_key in children.iter().filter_map(serde_json::Value::as_str) {
                self.visit(child_key, depth + 1);
            }
        }
    }
}

impl AccessibilitySnapshot {
    fn read(window: &Window, picked: Option<&InspectorElementId>) -> Option<Self> {
        let json = window.debug_a11y_tree_json()?;
        Self::parse(&json, picked)
    }

    fn parse(json: &str, picked: Option<&InspectorElementId>) -> Option<Self> {
        let tree: serde_json::Value = serde_json::from_str(json).ok()?;
        let root_key = tree["root"].as_str()?;
        let nodes_map = tree["nodes"].as_object()?;

        let mut builder = AccessibilityTreeBuilder {
            nodes_map,
            gpui_focus: tree["gpui_focus"].as_str(),
            active_descendant_focus: tree["active_descendant_focus"].as_str(),
            matcher: picked_matcher(picked),
            visited: HashSet::new(),
            nodes: Vec::new(),
            focusable_count: 0,
            unlabeled_count: 0,
            picked_accesskit_id: None,
            gpui_focused_accesskit_id: None,
            active_descendant_accesskit_id: None,
        };
        builder.visit(root_key, 0);

        Some(Self {
            nodes: builder.nodes,
            picked_accesskit_id: builder.picked_accesskit_id,
            focused_accesskit_id: builder
                .active_descendant_accesskit_id
                .or(builder.gpui_focused_accesskit_id),
            focusable_count: builder.focusable_count,
            unlabeled_count: builder.unlabeled_count,
        })
    }

    fn node_by_accesskit_id(&self, id: &str) -> Option<&AccessibilityNode> {
        self.nodes
            .iter()
            .find(|node| node.accesskit_id.as_ref() == id)
    }

    fn picked_node(&self) -> Option<&AccessibilityNode> {
        self.picked_accesskit_id
            .as_deref()
            .and_then(|id| self.node_by_accesskit_id(id))
    }

    fn focused_node(&self) -> Option<&AccessibilityNode> {
        self.focused_accesskit_id
            .as_deref()
            .and_then(|id| self.node_by_accesskit_id(id))
    }
}

struct AccessibilityInspector {
    show_accessibility: bool,
    show_focusable_only: bool,
    picked_id: Option<InspectorElementId>,
    selected_accesskit_id: Option<SharedString>,
    snapshot: Option<AccessibilitySnapshot>,
}

impl AccessibilityInspector {
    fn new() -> Self {
        Self {
            show_accessibility: false,
            show_focusable_only: false,
            picked_id: None,
            selected_accesskit_id: None,
            snapshot: None,
        }
    }

    fn sync_picked(&mut self, picked: Option<&InspectorElementId>) {
        if self.picked_id.as_ref() != picked {
            self.picked_id = picked.cloned();
            self.selected_accesskit_id = None;
            self.snapshot = None;
        }
    }

    fn inspected_node<'a>(
        &self,
        snapshot: &'a AccessibilitySnapshot,
    ) -> Option<&'a AccessibilityNode> {
        if let Some(selected_id) = self.selected_accesskit_id.as_deref()
            && let Some(node) = snapshot.node_by_accesskit_id(selected_id)
        {
            return Some(node);
        }
        if let Some(picked) = snapshot.picked_node() {
            return Some(picked);
        }
        if self.picked_id.is_some() {
            return None;
        }
        snapshot.focused_node()
    }

    fn render_node_row(
        &self,
        node: &AccessibilityNode,
        is_selected: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let row_id = SharedString::from(format!("inspector-a11y-node-{}", node.accesskit_id));
        let click_id = node.accesskit_id.clone();
        let is_unlabeled = node.is_unlabeled_control();
        let is_focused = node.is_focused_or_active();
        let indent_depth = node.depth.min(12) as f32;

        h_flex()
            .id(row_id)
            .w_full()
            .items_center()
            .gap_2()
            .px_2()
            .py_1()
            .rounded(cx.theme().radius)
            .when(!self.show_focusable_only && node.depth > 0, |this| {
                this.pl(rems(0.5 + indent_depth * 0.75))
            })
            .when(is_selected, |this| this.bg(cx.theme().list_active))
            .when(!is_selected && is_focused, |this| {
                this.bg(cx.theme().primary.opacity(0.08))
            })
            .hover(|this| this.bg(cx.theme().list_hover))
            .on_click(cx.listener(move |this, _, window, _| {
                this.selected_accesskit_id = Some(click_id.clone());
                window.refresh();
            }))
            .when_some(
                self.show_focusable_only
                    .then_some(node.focus_order)
                    .flatten(),
                |this, order| {
                    this.child(
                        div()
                            .w_6()
                            .flex_shrink_0()
                            .text_right()
                            .font_family(cx.theme().mono_font_family.clone())
                            .text_xs()
                            .text_color(cx.theme().muted_foreground)
                            .child(format!("{order}")),
                    )
                },
            )
            .child(
                div()
                    .flex_shrink_0()
                    .font_family(cx.theme().mono_font_family.clone())
                    .text_xs()
                    .text_color(if is_selected || is_focused {
                        cx.theme().foreground
                    } else {
                        cx.theme().muted_foreground
                    })
                    .child(node.role.clone()),
            )
            .child(div().flex_1().min_w_0().truncate().text_xs().map(|this| {
                match &node.label {
                    Some(label) => this.text_color(cx.theme().foreground).child(label.clone()),
                    None if is_unlabeled => this
                        .text_color(cx.theme().warning)
                        .child(t!("Inspector.unlabeled").into_owned()),
                    None => this,
                }
            }))
            .when(
                !self.show_focusable_only && node.focusable && !is_focused,
                |this| {
                    this.when_some(node.focus_order, |this, order| {
                        this.child(
                            div()
                                .flex_shrink_0()
                                .font_family(cx.theme().mono_font_family.clone())
                                .text_xs()
                                .text_color(cx.theme().muted_foreground)
                                .child(format!("#{order}")),
                        )
                    })
                },
            )
            .when(node.picked, |this| {
                this.child(
                    Tag::secondary()
                        .xsmall()
                        .child(t!("Inspector.picked").into_owned()),
                )
            })
            .when(node.focused, |this| {
                this.child(
                    Tag::primary()
                        .xsmall()
                        .child(t!("Inspector.focused").into_owned()),
                )
            })
            .when(!node.focused && node.active_descendant, |this| {
                this.child(
                    Tag::primary()
                        .outline()
                        .xsmall()
                        .child(t!("Inspector.active").into_owned()),
                )
            })
            .into_any_element()
    }

    fn render_accessibility(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        if !window.is_a11y_active() {
            return v_flex()
                .flex_1()
                .min_h_0()
                .text_sm()
                .text_color(cx.theme().muted_foreground)
                .child(t!("Inspector.inactive").into_owned())
                .into_any_element();
        }

        if self.snapshot.is_none() {
            self.snapshot = AccessibilitySnapshot::read(window, self.picked_id.as_ref());
        }

        // The inspector renders before GPUI finishes this frame's tree.
        // Refresh only when the accessibility snapshot changes, including focus.
        cx.on_next_frame(window, |this, window, _| {
            if !this.show_accessibility || !window.is_a11y_active() {
                return;
            }
            let next = AccessibilitySnapshot::read(window, this.picked_id.as_ref());
            if this.snapshot != next {
                this.snapshot = next;
                window.refresh();
            }
        });

        let Some(snapshot) = self.snapshot.clone() else {
            return v_flex()
                .flex_1()
                .min_h_0()
                .text_sm()
                .text_color(cx.theme().muted_foreground)
                .child(t!("Inspector.empty_selection").into_owned())
                .into_any_element();
        };

        let inspected = self.inspected_node(&snapshot);
        let selected_accesskit_id = inspected.map(|node| node.accesskit_id.clone());

        let details_section = match inspected {
            Some(node) => div()
                .id("inspector-a11y-details")
                .flex_shrink_0()
                .w_full()
                .max_h(rems(14.))
                .overflow_y_scrollbar()
                .child(node.details_list(cx))
                .into_any_element(),
            None => div()
                .flex_shrink_0()
                .text_sm()
                .text_color(cx.theme().muted_foreground)
                .child(if self.picked_id.is_some() {
                    t!("Inspector.unmatched").into_owned()
                } else {
                    t!("Inspector.empty_selection").into_owned()
                })
                .into_any_element(),
        };

        let visible_rows: Vec<AnyElement> = snapshot
            .nodes
            .iter()
            .filter(|node| !self.show_focusable_only || node.focusable)
            .map(|node| {
                let is_selected =
                    selected_accesskit_id.as_deref() == Some(node.accesskit_id.as_ref());
                self.render_node_row(node, is_selected, cx)
            })
            .collect();

        let summary = t!(
            "Inspector.nodes_summary",
            count = snapshot.nodes.len(),
            focusable = snapshot.focusable_count
        )
        .into_owned();

        v_flex()
            .flex_1()
            .min_h_0()
            .gap_y_3()
            .child(details_section)
            .child(
                v_flex()
                    .flex_1()
                    .min_h_0()
                    .gap_y_2()
                    .pt_3()
                    .border_t_1()
                    .border_color(cx.theme().border)
                    .child(
                        h_flex()
                            .flex_wrap()
                            .justify_between()
                            .items_center()
                            .gap_2()
                            .child(
                                TabBar::new("inspector-a11y-mode")
                                    .segmented()
                                    .xsmall()
                                    .selected_index(usize::from(self.show_focusable_only))
                                    .on_click(cx.listener(|this, ix: &usize, window, _| {
                                        this.show_focusable_only = *ix == 1;
                                        window.refresh();
                                    }))
                                    .child(t!("Inspector.tree").into_owned())
                                    .child(t!("Inspector.focus_order").into_owned()),
                            )
                            .child(
                                h_flex()
                                    .gap_2()
                                    .text_xs()
                                    .text_color(cx.theme().muted_foreground)
                                    .child(summary)
                                    .when(snapshot.unlabeled_count > 0, |this| {
                                        this.child(
                                            div().text_color(cx.theme().warning).child(
                                                t!(
                                                    "Inspector.unlabeled_count",
                                                    count = snapshot.unlabeled_count
                                                )
                                                .into_owned(),
                                            ),
                                        )
                                    }),
                            ),
                    )
                    .child(
                        div()
                            .id("inspector-a11y-tree")
                            .flex_1()
                            .min_h_0()
                            .w_full()
                            .overflow_y_scrollbar()
                            .child(if visible_rows.is_empty() {
                                div()
                                    .py_2()
                                    .text_xs()
                                    .text_color(cx.theme().muted_foreground)
                                    .child(if self.show_focusable_only {
                                        t!("Inspector.no_focusable_nodes").into_owned()
                                    } else {
                                        t!("Inspector.no_nodes").into_owned()
                                    })
                                    .into_any_element()
                            } else {
                                v_flex()
                                    .w_full()
                                    .gap_0p5()
                                    .children(visible_rows)
                                    .into_any_element()
                            }),
                    ),
            )
            .into_any_element()
    }
}

impl Render for DivInspector {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        v_flex().size_full().gap_y_4().text_sm().when_some(
            self.inspector_state.as_ref(),
            |this, state| {
                this.child(
                    DescriptionList::new()
                        .columns(1)
                        .label_width(px(110.))
                        .bordered(false)
                        .item("Origin", format!("{}", state.bounds.origin), 1)
                        .item("Size", format!("{}", state.bounds.size), 1)
                        .item("Content Size", format!("{}", state.content_size), 1),
                )
                .child(
                    v_flex()
                        .flex_1()
                        .h_2_5()
                        .gap_y_3()
                        .child(
                            h_flex()
                                .justify_between()
                                .gap_x_2()
                                .child("Rust Styles")
                                .child(Button::new("rust-reset").label("Reset").small().on_click(
                                    cx.listener(|this, _, window, cx| {
                                        this.reset_style(window, cx);
                                    }),
                                )),
                        )
                        .child(
                            v_flex()
                                .flex_1()
                                .gap_y_1()
                                .font_family(cx.theme().mono_font_family.clone())
                                .text_size(cx.theme().mono_font_size)
                                .child(Editor::new(&self.rust_state.state).h(gpui::relative(1.)))
                                .when_some(self.rust_state.error.clone(), |this, err| {
                                    this.child(Alert::error("rust-error", err).text_xs())
                                }),
                        ),
                )
                .child(
                    v_flex()
                        .flex_1()
                        .gap_y_3()
                        .h_2_5()
                        .flex_shrink_0()
                        .child(
                            h_flex()
                                .gap_x_2()
                                .child(div().flex_1().child("JSON Styles"))
                                .child(Button::new("json-reset").label("Reset").small().on_click(
                                    cx.listener(|this, _, window, cx| {
                                        this.reset_style(window, cx);
                                    }),
                                )),
                        )
                        .child(
                            v_flex()
                                .flex_1()
                                .gap_y_1()
                                .font_family(cx.theme().mono_font_family.clone())
                                .text_size(cx.theme().mono_font_size)
                                .child(Editor::new(&self.json_state.state).h(gpui::relative(1.)))
                                .when_some(self.json_state.error.clone(), |this, err| {
                                    this.child(Alert::error("json-error", err).text_xs())
                                }),
                        ),
                )
            },
        )
    }
}

fn render_inspector(
    inspector: &mut Inspector,
    window: &mut Window,
    cx: &mut Context<Inspector>,
) -> AnyElement {
    let inspector_element_id = inspector.active_element_id();
    let source_location =
        inspector_element_id.map(|id| SharedString::new(format!("{}", id.path.source_location)));
    let element_global_id = inspector_element_id.map(|id| format!("{}", id.path.global_id));

    let a11y_inspector = window.use_keyed_state("inspector-accessibility", cx, |_, _| {
        AccessibilityInspector::new()
    });
    let show_accessibility = a11y_inspector.update(cx, |this, _| {
        this.sync_picked(inspector_element_id);
        this.show_accessibility
    });
    let tab_state = a11y_inspector.clone();

    v_flex()
        .id("inspector")
        // GPUI renders the inspector outside Base's Root key context. Let Tab
        // leave the tab bar and adjacent controls after editor bindings run.
        .on_key_down(|event, window, cx| {
            let key = &event.keystroke;
            if key.key != "tab" || !key.modifiers.is_subset_of(&gpui::Modifiers::shift()) {
                return;
            }
            if key.modifiers.shift {
                window.focus_prev(cx);
            } else {
                window.focus_next(cx);
            }
            cx.stop_propagation();
        })
        .font_family(cx.theme().font_family.clone())
        .size_full()
        .bg(cx.theme().tokens.background)
        .border_l_1()
        .border_color(cx.theme().border)
        .text_color(cx.theme().foreground)
        .child(
            h_flex()
                .w_full()
                .justify_between()
                .gap_2()
                .h(TITLE_BAR_HEIGHT)
                .line_height(TITLE_BAR_HEIGHT)
                .overflow_x_hidden()
                .px_2()
                .border_b_1()
                .border_color(cx.theme().title_bar_border)
                .bg(cx.theme().tokens.title_bar)
                .child(
                    h_flex()
                        .gap_2()
                        .text_sm()
                        .child(
                            Button::new("inspect")
                                .icon(IconName::Inspector)
                                .selected(inspector.is_picking())
                                .toggled(inspector.is_picking())
                                .small()
                                .ghost()
                                .on_click(cx.listener(|this, _, window, _| {
                                    this.start_picking();
                                    window.refresh();
                                })),
                        )
                        .child("Inspector"),
                )
                .child(
                    Button::new("close")
                        .icon(IconName::Close)
                        .small()
                        .ghost()
                        .on_click(|_, window, cx| {
                            window.dispatch_action(Box::new(ToggleInspector), cx);
                        }),
                ),
        )
        .child(
            TabBar::new("inspector-tabs")
                .underline()
                .px_3()
                .selected_index(usize::from(show_accessibility))
                .on_click(move |ix: &usize, window, cx| {
                    tab_state.update(cx, |this, _| {
                        this.show_accessibility = *ix == 1;
                        this.snapshot = None;
                    });
                    window.refresh();
                })
                .child(t!("Inspector.styles").into_owned())
                .child(t!("Inspector.accessibility").into_owned()),
        )
        .child(
            v_flex()
                .flex_1()
                .min_h_0()
                .p_3()
                .gap_y_3()
                .text_sm()
                .map(|this| {
                    if show_accessibility {
                        this.child(a11y_inspector.update(cx, |inspector, cx| {
                            inspector.render_accessibility(window, cx)
                        }))
                    } else {
                        this.when_some(source_location, |this, source_location| {
                            this.child(
                                h_flex()
                                    .gap_x_2()
                                    .text_sm()
                                    .child(
                                        Link::new("source-location")
                                            .href(format!("file://{}", source_location))
                                            .child(source_location.clone())
                                            .flex_1()
                                            .overflow_x_hidden(),
                                    )
                                    .child(
                                        Clipboard::new("copy-source-location")
                                            .value(source_location),
                                    ),
                            )
                        })
                        .children(element_global_id)
                        .children(inspector.render_inspector_states(window, cx))
                    }
                }),
        )
        .into_any_element()
}

struct LspProvider {}

impl CompletionProvider for LspProvider {
    fn completions(
        &self,
        rope: &ropey::Rope,
        offset: usize,
        _: lsp_types::CompletionContext,
        _: &mut Window,
        cx: &mut App,
    ) -> Task<Result<CompletionResponse>> {
        let mut left_offset = 0;
        while left_offset < 100 {
            match rope.char_at(offset.saturating_sub(left_offset)) {
                Some('.') => {
                    break;
                }
                None => break,
                _ => {}
            }
            left_offset += 1;
        }
        let start = offset.saturating_sub(left_offset);
        let trigger_character = rope.slice(start..offset).to_string();
        if !trigger_character.starts_with('.') {
            return Task::ready(Ok(CompletionResponse::Array(vec![])));
        }

        let start_pos = rope.offset_to_position(start);
        let end_pos = rope.offset_to_position(offset);

        cx.background_spawn(async move {
            let styles = StyleMethods::get()
                .map
                .iter()
                .filter_map(|(name, method)| {
                    let prefix = &trigger_character[1..];
                    if name.starts_with(&prefix) {
                        Some(CompletionItem {
                            label: name.to_string(),
                            filter_text: Some(prefix.to_string()),
                            kind: Some(CompletionItemKind::METHOD),
                            detail: Some("()".to_string()),
                            documentation: method
                                .documentation
                                .as_ref()
                                .map(|doc| lsp_types::Documentation::String(doc.to_string())),
                            text_edit: Some(CompletionTextEdit::Edit(TextEdit {
                                range: lsp_types::Range {
                                    start: start_pos,
                                    end: end_pos,
                                },
                                new_text: format!(".{}()", name),
                            })),
                            ..Default::default()
                        })
                    } else {
                        None
                    }
                })
                .collect::<Vec<_>>();

            Ok(CompletionResponse::Array(styles))
        })
    }

    fn is_completion_trigger(&self, _: usize, _: &str, _: &mut App) -> bool {
        true
    }
}

#[cfg(test)]
mod tests {
    use gpui::{AbsoluteLength, DefiniteLength, Length, rems};
    use indoc::indoc;
    use lsp_types::Position;

    #[cfg(debug_assertions)]
    #[gpui::test]
    fn accessibility_matches_the_picked_path_and_tracks_focus(cx: &mut gpui::TestAppContext) {
        use super::AccessibilityNode;
        use gpui::{
            Context, FocusHandle, InteractiveElement as _, IntoElement, ParentElement as _, Render,
            Role, StatefulInteractiveElement as _, Styled as _, Window, div, point,
            prelude::FluentBuilder as _, px, size,
        };
        use std::{cell::RefCell, rc::Rc};

        struct Controls(FocusHandle);
        impl Render for Controls {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                // Even the anonymous child shares its parent's source location.
                fn control() -> gpui::Div {
                    div()
                }
                // Same source and leaf ID, but only the first control has a role.
                div().flex().children((0..2usize).map(|ix| {
                    div()
                        .id(ix)
                        .child(control().id("save").size(px(80.)).when(ix == 0, |this| {
                            this.role(Role::Button)
                                .aria_label("Save")
                                .track_focus(&self.0)
                                .child(control().size(px(20.)))
                        }))
                }))
            }
        }

        let picked = Rc::new(RefCell::new(None));
        let selected = picked.clone();
        cx.update(|cx| {
            cx.set_inspector_renderer(Box::new(move |inspector, _, _| {
                *selected.borrow_mut() = inspector.active_element_id().cloned();
                div().into_any_element()
            }));
        });
        let (_, cx) = cx.add_window_view(|_, cx| Controls(cx.focus_handle().tab_stop(true)));
        cx.simulate_resize(size(px(1000.), px(300.)));
        cx.simulate_accessibility_activation();
        cx.update(|window, cx| {
            window.toggle_inspector(cx);
            window.draw(cx).clear(cx);
            window.simulate_mouse_move(point(px(40.), px(40.)), cx);
            window.draw(cx).clear(cx);
            let node = |window: &Window| {
                AccessibilityNode::read(window, picked.borrow().as_ref().unwrap())
            };
            let save = node(window).unwrap();
            assert_eq!(save.role.as_str(), "Button");
            assert_eq!(save.label.as_deref(), Some("Save"));
            assert!(save.focusable && !save.focused);
            window.focus_next(cx);
            window.draw(cx).clear(cx);
            assert!(node(window).unwrap().focused);

            window.simulate_mouse_move(point(px(10.), px(10.)), cx);
            window.draw(cx).clear(cx);
            assert_eq!(picked.borrow().as_ref().unwrap().instance_id, 1);
            assert!(node(window).is_none());

            window.simulate_mouse_move(point(px(120.), px(40.)), cx);
            window.draw(cx).clear(cx);
            assert!(node(window).is_none());
        });
    }

    #[test]
    fn accessibility_snapshot_parses_tree_focus_order_unlabeled_and_details() {
        use super::{AccessibilityDetail, AccessibilitySnapshot};

        let inspector_view = std::any::type_name::<gpui::Inspector>();
        let json = serde_json::json!({
            "root": "a",
            "gpui_focus": "e",
            "active_descendant_focus": "f",
            "nodes": {
                "a": {
                    "accesskit_id": "1",
                    "children": ["b", "e", "g", "i"],
                    "aria": { "role": "Window", "label": "Demo" }
                },
                "b": {
                    "accesskit_id": "2",
                    "children": ["c", "d"],
                    "aria": { "role": "Toolbar" }
                },
                "c": {
                    "accesskit_id": "3",
                    "element_id": "\"save-btn\"",
                    "aria": {
                        "role": "Button",
                        "label": "Save",
                        "description": "Save document",
                        "keyboard_shortcut": "Cmd+S",
                        "on_action": ["Click", "Focus"]
                    }
                },
                "d": {
                    "accesskit_id": "4",
                    "aria": {
                        "role": "Button",
                        "on_action": ["Click", "Focus"]
                    }
                },
                "e": {
                    "accesskit_id": "5",
                    "children": ["f"],
                    "aria": {
                        "role": "ListBox",
                        "label": "Results",
                        "expanded": true,
                        "on_action": ["Focus"]
                    }
                },
                "f": {
                    "accesskit_id": "6",
                    "aria": {
                        "role": "ListBoxOption",
                        "label": "First item",
                        "selected": true
                    }
                },
                "g": {
                    "accesskit_id": "7",
                    "children": ["a"],
                    "aria": {
                        "role": "Slider",
                        "label": "Volume",
                        "numeric_value": 50.0,
                        "min_numeric_value": 0.0,
                        "max_numeric_value": 100.0
                    }
                },
                "i": {
                    "accesskit_id": "9",
                    "view": inspector_view,
                    "children": ["j"],
                    "aria": {
                        "role": "Button",
                        "on_action": ["Focus"]
                    }
                },
                "j": {
                    "accesskit_id": "10",
                    "aria": {
                        "role": "StaticText",
                        "label": "Inspector"
                    }
                }
            }
        })
        .to_string();

        let snapshot = AccessibilitySnapshot::parse(&json, None).unwrap();

        #[cfg(debug_assertions)]
        let expected_roles = vec![
            ("Window", 0),
            ("Toolbar", 1),
            ("Button", 2),
            ("Button", 2),
            ("ListBox", 1),
            ("ListBoxOption", 2),
            ("Slider", 1),
        ];
        #[cfg(not(debug_assertions))]
        let expected_roles = vec![
            ("Window", 0),
            ("Toolbar", 1),
            ("Button", 2),
            ("Button", 2),
            ("ListBox", 1),
            ("ListBoxOption", 2),
            ("Slider", 1),
            ("Button", 1),
            ("StaticText", 2),
        ];

        let actual_roles: Vec<(&str, usize)> = snapshot
            .nodes
            .iter()
            .map(|node| (node.role.as_ref(), node.depth))
            .collect();
        assert_eq!(actual_roles, expected_roles);

        #[cfg(debug_assertions)]
        {
            assert_eq!(snapshot.focusable_count, 3);
            assert_eq!(snapshot.unlabeled_count, 1);
        }

        let save = snapshot.node_by_accesskit_id("3").unwrap();
        assert_eq!(save.focus_order, Some(1));
        assert_eq!(save.element_id.as_deref(), Some("\"save-btn\""));
        assert!(!save.is_unlabeled_control());
        assert!(
            save.details
                .contains(&AccessibilityDetail::Description("Save document".into()))
        );
        assert!(
            save.details
                .contains(&AccessibilityDetail::Shortcut("Cmd+S".into()))
        );
        assert!(
            save.details
                .contains(&AccessibilityDetail::Actions("Click, Focus".into()))
        );

        let unlabeled_button = snapshot.node_by_accesskit_id("4").unwrap();
        assert_eq!(unlabeled_button.focus_order, Some(2));
        assert!(unlabeled_button.is_unlabeled_control());

        let toolbar = snapshot.node_by_accesskit_id("2").unwrap();
        assert!(!toolbar.is_unlabeled_control());

        let listbox = snapshot.node_by_accesskit_id("5").unwrap();
        assert!(listbox.focused);
        assert!(!listbox.active_descendant);
        assert_eq!(listbox.focus_order, Some(3));
        assert!(
            listbox
                .details
                .contains(&AccessibilityDetail::Expanded(true))
        );

        let option = snapshot.node_by_accesskit_id("6").unwrap();
        assert!(!option.focused);
        assert!(option.active_descendant);
        assert!(
            option
                .details
                .contains(&AccessibilityDetail::Selected(true))
        );
        assert_eq!(
            snapshot.focused_node().map(|n| n.accesskit_id.as_ref()),
            Some("6")
        );

        let slider = snapshot.node_by_accesskit_id("7").unwrap();
        assert!(
            slider
                .details
                .contains(&AccessibilityDetail::Value("50 (0–100)".into()))
        );
    }

    #[test]
    fn accessibility_inspector_selection_tracks_clicked_and_focused_nodes() {
        use super::{AccessibilityInspector, AccessibilitySnapshot};

        let json = serde_json::json!({
            "root": "a",
            "gpui_focus": "b",
            "nodes": {
                "a": {
                    "accesskit_id": "1",
                    "children": ["b", "c"],
                    "aria": { "role": "Window" }
                },
                "b": {
                    "accesskit_id": "2",
                    "aria": { "role": "Button", "label": "First", "on_action": ["Focus"] }
                },
                "c": {
                    "accesskit_id": "3",
                    "aria": { "role": "Button", "label": "Second", "on_action": ["Focus"] }
                }
            }
        })
        .to_string();

        let snapshot = AccessibilitySnapshot::parse(&json, None).unwrap();
        let mut inspector = AccessibilityInspector::new();

        // Defaults to the currently focused node when nothing is picked or selected.
        assert_eq!(
            inspector
                .inspected_node(&snapshot)
                .map(|node| node.accesskit_id.as_ref()),
            Some("2")
        );

        // Selecting a row in the tree inspects that row.
        inspector.selected_accesskit_id = Some("3".into());
        assert_eq!(
            inspector
                .inspected_node(&snapshot)
                .map(|node| node.accesskit_id.as_ref()),
            Some("3")
        );
    }

    #[cfg(debug_assertions)]
    #[gpui::test]
    fn accessibility_snapshot_tracks_window_tree_focus_and_excludes_inspector_chrome(
        cx: &mut gpui::TestAppContext,
    ) {
        use super::AccessibilitySnapshot;
        use gpui::{
            Context, FocusHandle, InteractiveElement as _, IntoElement, ParentElement as _, Render,
            Role, StatefulInteractiveElement as _, Styled as _, Window, div, px, size,
        };

        struct Screen {
            first: FocusHandle,
            second: FocusHandle,
        }

        impl Render for Screen {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                div()
                    .id("toolbar")
                    .role(Role::Toolbar)
                    .flex()
                    .child(
                        div()
                            .id("save")
                            .role(Role::Button)
                            .aria_label("Save")
                            .track_focus(&self.first)
                            .size(px(80.)),
                    )
                    .child(
                        div()
                            .id("icon-only")
                            .role(Role::Button)
                            .track_focus(&self.second)
                            .size(px(40.)),
                    )
            }
        }

        cx.update(crate::init);
        let (_, cx) = cx.add_window_view(|_, cx| Screen {
            first: cx.focus_handle().tab_stop(true),
            second: cx.focus_handle().tab_stop(true),
        });
        cx.simulate_resize(size(px(1000.), px(400.)));
        cx.simulate_accessibility_activation();

        cx.update(|window, cx| {
            window.toggle_inspector(cx);
            window.draw(cx).clear(cx);

            let snapshot = AccessibilitySnapshot::read(window, None).unwrap();
            let labels: Vec<(&str, Option<&str>, Option<usize>)> = snapshot
                .nodes
                .iter()
                .map(|n| (n.role.as_ref(), n.label.as_deref(), n.focus_order))
                .collect();

            assert_eq!(
                labels,
                vec![
                    ("Window", None, None),
                    ("Toolbar", None, None),
                    ("Button", Some("Save"), Some(1)),
                    ("Button", None, Some(2)),
                ]
            );
            assert_eq!(snapshot.focusable_count, 2);
            assert_eq!(snapshot.unlabeled_count, 1);
            assert!(snapshot.focused_node().is_none());

            window.focus_next(cx);
            window.draw(cx).clear(cx);
            let after_first_tab = AccessibilitySnapshot::read(window, None).unwrap();
            assert_eq!(
                after_first_tab
                    .focused_node()
                    .and_then(|n| n.label.as_deref()),
                Some("Save")
            );
            assert_eq!(
                after_first_tab.focused_node().and_then(|n| n.focus_order),
                Some(1)
            );

            window.focus_next(cx);
            window.draw(cx).clear(cx);
            let after_second_tab = AccessibilitySnapshot::read(window, None).unwrap();
            let focused = after_second_tab.focused_node().unwrap();
            assert_eq!(focused.role.as_ref(), "Button");
            assert!(focused.is_unlabeled_control());
            assert_eq!(focused.focus_order, Some(2));
        });
    }

    #[test]
    fn test_rust_to_style() {
        let (style, diagnostics) = super::rust_to_style(
            Default::default(),
            indoc! {r#"
            fn build() -> Div {
                div()
                    .p_1()
                    // This is a comment
                    .mx_2()
            }
            "#},
        );
        assert_eq!(diagnostics, vec![]);
        assert_eq!(
            style.padding.left,
            Some(DefiniteLength::Absolute(AbsoluteLength::Rems(rems(0.25))))
        );
        assert_eq!(
            style.margin.left,
            Some(Length::Definite(DefiniteLength::Absolute(
                AbsoluteLength::Rems(rems(0.5))
            )))
        );

        let (_, diagnostics) = super::rust_to_style(
            Default::default(),
            indoc! {r#"
            fn build() -> Div {
                div()
                    .p_1()
                    // This is a comment
                    .unknown_method
                    .bad_method()
            }
            "#},
        );

        assert_eq!(diagnostics.len(), 2);
        assert_eq!(diagnostics[0].message, "unknown method `unknown_method`");
        assert_eq!(diagnostics[0].range.start, Position::new(4, 9));
        assert_eq!(diagnostics[0].range.end, Position::new(4, 23));
        assert_eq!(diagnostics[1].message, "unknown method `bad_method`");
        assert_eq!(diagnostics[1].range.start, Position::new(5, 9));
        assert_eq!(diagnostics[1].range.end, Position::new(5, 19));
    }
}
