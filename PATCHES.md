# ShareX fork of longbridge/gpui-kit

GitHub fork of [longbridge/gpui-kit](https://github.com/longbridge/gpui-kit), kept by the ShareX team for the ShareX Rust rewrite ([ShareX/ShareX-Rust](https://github.com/ShareX/ShareX-Rust)). It was a plain copy until 13 December 2026, when it was re-created as a fork so patches can go upstream as pull requests. The old copy is kept as [ShareX/gpui-kit-copy](https://github.com/ShareX/gpui-kit-copy).

| Branch | What it is |
|---|---|
| `main` | Upstream's `main` as of the fork (13 December 2026). Not synced since (see below) |
| `sharex` (default) | Tag `v0.13.0` (`24bbe05a`) plus our patches listed below. ShareX uses it as `gpui-kit`, `gpui-component`, `gpui-base`, `gpui-component-macros` and `gpui-kit-assets` 0.13.0+sharex.2 |

ShareX-Rust pins a commit of this repository with the `rev` of five `[patch.crates-io]` entries in its `Cargo.toml`,
so a change here reaches ShareX only after a ShareX-Rust PR moves that `rev`.

## Patches

### At a glance

Two patches on top of upstream `v0.13.0`.

| # | Where | What was wrong | ShareX-Rust issue | Commit | Upstream |
|---|---|---|---|---|---|
| 1 | All | A word that fit moved to the next row because its trailing space did not | #1653 | [`00cc8f5`](https://github.com/ShareX/gpui-kit/commit/00cc8f59), follow-ups [`3325cc6`](https://github.com/ShareX/gpui-kit/commit/3325cc69), [`29aef3c`](https://github.com/ShareX/gpui-kit/commit/29aef3ce), [`d3a918d`](https://github.com/ShareX/gpui-kit/commit/d3a918d9) and [`3b8de25`](https://github.com/ShareX/gpui-kit/commit/3b8de25c) | Can go upstream, not proposed yet |
| 2 | All | A row could end in the hyphen that starts a word, splitting `-draw_mouse` | #1672 | [`a640d0c`](https://github.com/ShareX/gpui-kit/commit/a640d0c7), follow-up [`1918536`](https://github.com/ShareX/gpui-kit/commit/19185364) | Can go upstream, not proposed yet |

Each patch is one commit and gets a row here and a paragraph under Details, in the same push. To check this list
against the branch: `git log --no-merges v0.13.0..sharex` (commits that only touch documentation or versions are not
patches).

### Details

Both are in `gpui-base`, in the text input's wrapper (`input/editor/display_map/text_wrapper.rs`), which text areas and
the code editor use. Labels and tooltips wrap with GPUI's own `LineWrapper`, which these do not change, and so do the
input's lines that hold inline elements. Lines with inlays or styled spans get both patches.

1. **Trailing spaces hang past the wrap width.** The wrapper measured a row with its trailing spaces. It now leaves
   them out, as the C# ShareX does, both in the search and in the shortcut for a line that fits on one row. A paragraph
   that reads right to left still counts them, since its rows are lined up by their whole width. Which way a line reads
   comes from its first letter that has a direction, not from the field's alignment. A caret that hung spaces take past
   the wrap width is drawn just inside it, since a host may clip the input there (`input/base/element.rs`). An inlay
   between a row's last word and its hung spaces is left out of that row's width.
2. **No break after a word-initial hyphen.** `unicode-linebreak` 0.1.5 does not implement rule LB20a of Unicode's line
   breaking algorithm (UAX #14). The wrapper, and the rich text wrap extension (`text/inline_flow.rs`), now drop that
   break, after a hyphen-minus or U+2010. A word too long for a row is still cut where it stops fitting.

## Versions

The five crates ShareX builds are `0.13.0+sharex.N`. The part after `+` is build metadata, so a requirement for
`0.13.0` still matches. Raise N with each change ShareX picks up.

## Tests

At `v0.13.0` some of upstream's own tests do not compile or fail (its CI run for the tag is red), so compare with the
tag before blaming a patch.

## Reading the source while debugging ShareX

This branch must stay at the upstream tag ShareX-Rust asks for (`gpui-kit` 0.13.0). Check out `sharex` next to the
ShareX-Rust checkout (`../gpui-kit`). The steps to build ShareX against this source are in ShareX-Rust's
`docs/rust/DEVELOPMENT.md`, section "GPUI Kit source".

## Syncing with upstream

Merge the new tag into `sharex` when ShareX-Rust moves to it, and set the five versions to `<new version>+sharex.1`. Do not rebase: that would need a force-push.

```bash
git fetch --tags upstream     # upstream = https://github.com/longbridge/gpui-kit.git
git switch sharex && git merge --no-ff <new tag>
git push origin sharex
```

The fork carries upstream's `main`, tags and build and release workflows (`.github/workflows`), which do not check
which repository they run in. Keep Actions turned off here, or turn those workflows off before turning Actions on.

## Sending a patch upstream

GitHub only accepts a pull request from a fork of the upstream repository. Rebase the patch onto upstream's `main`, push it to a branch of this fork and open the pull request from there against upstream's `main`. Follow upstream's contribution rules, including any contributor licence agreement.
