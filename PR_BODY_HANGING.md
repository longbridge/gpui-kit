feat(editor): add WrappingIndent::Hanging(columns)

## Summary

Soft-wrapped continuation lines currently support only `None` (flush) and `Same` (match the
first line's leading spaces). Editors commonly offer a fixed hanging indent of N columns
(CotEditor's *Indent wrapped lines* width), which `Same` cannot express when the first line is
not itself indented.

This adds `WrappingIndent::Hanging(columns)`:

- measurement reserves `columns` space widths for continuation rows (using the measured space
  width, so it works for proportional and monospaced fonts);
- `LineItem` carries the resulting pixel width, and the element uses it for `wrap_indent`
  instead of deriving the indent from the first line's characters;
- `None` and `Same` are unchanged.

## Public API

### gpui-base

```rust
pub enum WrappingIndent {
    None,
    #[default]
    Same,
    /// Continuation lines are indented by this many space columns.
    Hanging(u32),
}
```

No other public signature changes; `LineItem::indent_width` is crate-visible.

## Tests

- `cargo check -p gpui-base --locked`
- Added `wrap("abcdefgh", 5., WrappingIndent::Hanging(3)) == [5, 7]` alongside the existing
  `Same`/`None` wrapping tests.
