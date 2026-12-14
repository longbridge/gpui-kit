//! One-line JSON replies: `{"ok":true,...}` or `{"ok":false,"error":"..."}`.
use crate::{Bounds, ElementId, Pixels};
use gpui_base::test_support::ElementSnapshot;
use serde_json::{Value, json};

/// A successful reply; `ok` always comes first, then fields in insertion order.
#[derive(Default)]
pub(crate) struct Reply {
    fields: Vec<(&'static str, Value)>,
}

impl Reply {
    pub(crate) fn ok() -> Self {
        Self::default()
    }

    pub(crate) fn with(mut self, key: &'static str, value: impl Into<Value>) -> Self {
        self.fields.push((key, value.into()));
        self
    }

    pub(crate) fn to_line(&self) -> String {
        let mut line = String::from(r#"{"ok":true"#);
        for (key, value) in &self.fields {
            line.push(',');
            line.push_str(&Value::from(*key).to_string());
            line.push(':');
            line.push_str(&value.to_string());
        }
        line.push('}');
        line
    }
}

pub(crate) fn error_line(message: &str) -> String {
    format!(r#"{{"ok":false,"error":{}}}"#, Value::from(message))
}

pub(crate) fn is_error_line(line: &str) -> bool {
    line.starts_with(r#"{"ok":false"#)
}

pub(crate) fn bounds_json(bounds: Bounds<Pixels>) -> Value {
    json!({
        "x": f32::from(bounds.origin.x),
        "y": f32::from(bounds.origin.y),
        "width": f32::from(bounds.size.width),
        "height": f32::from(bounds.size.height),
    })
}

pub(crate) fn path_json(path: &[ElementId]) -> Value {
    path.iter().map(ToString::to_string).collect()
}

pub(crate) fn role_name(role: crate::Role) -> String {
    super::command::normalize_role(&format!("{role:?}"))
}

/// `ElementSnapshot::focused` panics when an element advertises focus without
/// a tracked binding; the driver reports that case as unknown instead.
pub(crate) fn focused(element: &ElementSnapshot) -> Option<bool> {
    let missed = format!("{element:#?}")
        .lines()
        .any(|line| line.trim() == "focused: <binding missed>,");
    if missed { None } else { element.focused() }
}

pub(crate) fn element_json(element: &ElementSnapshot) -> Value {
    let mut value = json!({
        "role": element.role().map(role_name),
        "label": element.label(),
        "value": element.value(),
        "bounds": bounds_json(element.bounds()),
        "visible": element.visible(),
        "focused": focused(element),
        "disabled": element.disabled(),
        "path": path_json(element.path()),
    });
    let object = value.as_object_mut().expect("an object");
    for (key, state) in [
        ("checked", element.checked()),
        ("selected", element.selected()),
        ("expanded", element.expanded()),
    ] {
        if let Some(state) = state {
            object.insert(key.into(), state.into());
        }
    }
    value
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{point, px, size};

    #[test]
    fn replies_are_single_line_json_with_ok_first() {
        assert_eq!(Reply::ok().to_line(), r#"{"ok":true}"#);
        let line = Reply::ok()
            .with("x", 10.5)
            .with(
                "path",
                path_json(&["root".into(), ElementId::NamedInteger("row".into(), 3)]),
            )
            .with(
                "bounds",
                bounds_json(Bounds::new(point(px(1.), px(2.)), size(px(3.), px(4.)))),
            )
            .with("label", "保存 \"draft\"\n😀")
            .to_line();
        // Nested key order depends on serde_json's features; top-level order is ours.
        assert!(line.starts_with(r#"{"ok":true,"x":10.5,"path":["root","row-3"],"bounds":{"#));
        assert!(line.ends_with(r#","label":"保存 \"draft\"\n😀"}"#));
        assert_eq!(
            serde_json::from_str::<Value>(&line).unwrap(),
            json!({
                "ok": true,
                "x": 10.5,
                "path": ["root", "row-3"],
                "bounds": {"x": 1.0, "y": 2.0, "width": 3.0, "height": 4.0},
                "label": "保存 \"draft\"\n😀",
            })
        );
        assert!(!line.contains('\n'));
        assert_eq!(
            error_line("no element matches label:\"Save\"\n"),
            r#"{"ok":false,"error":"no element matches label:\"Save\"\n"}"#
        );
        assert!(is_error_line(&error_line("x")));
        assert!(!is_error_line(&Reply::ok().to_line()));
        assert_eq!(role_name(crate::Role::CheckBox), "checkbox");
    }
}
