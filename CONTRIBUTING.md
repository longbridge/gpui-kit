# Contributing Guide

Contributions are welcome, if you find some bugs or have some ideas, please open an issue or submit a pull request.

Please ensure that you are using clean code, following the coding style and code organization in existing code, and make sure all the tests pass.

Please submit **one PR that does one thing**, this is important, and helps us to review your code more easily and push to merge fast.

## GPUI and GPUI Kit

GPUI Kit is built on top of GPUI. We do not aim to fork GPUI or maintain a separate GPUI implementation.

GPUI provides the core rendering, windowing, and platform capabilities. GPUI Kit focuses on the application layer, including UI components, application frameworks, developer tooling, and native integrations.

Changes to GPUI's core APIs or platform behavior should be contributed upstream. 

Extensions that can be implemented on top of GPUI without modifying it are welcome in GPUI Kit.

The default runtime uses exact, matching releases from [standalone GPUI](https://github.com/zed-industries/gpui). Keep the existing `gpui-pre` feature name for compatibility; it now selects the official runtime. Use Rust 1.100 or newer for this dependency generation.

The snapshot proc macros remain a compatibility layer so Kit-only consumers do not need new imports or crate aliases. A separate unpublished adapter connects the native examples to the existing HTTP transport. Neither compatibility layer uses the old GPUI runtime. Keep their snapshot versions aligned as a separate family.

When updating, upgrade the official pins together, update Cargo.lock, run both backend lanes, and check the isolated consumer under `tests/fixtures/kit-only`. The exact-pin guard checks both families. Adapt Kit to official GPUI rather than forking the runtime.

This process allows the community to follow GPUI development with tested releases while keeping GPUI Kit aligned with upstream and compatible with official GPUI crates.

## AI-Assisted Contributions

GPUI Kit fully embraces AI-assisted development. We welcome contributions
written with AI, including pull requests where 100% of the code was generated
by AI.

What matters is not who wrote the code, but whether the change is thoughtful,
focused, and well validated. The contributor is always responsible for the
final result.

Before opening a pull request, please make sure that:

- The problem is real and the change is necessary.
- The API and implementation follow the existing patterns of GPUI and GPUI Kit.
- UI changes follow GPUI Kit's existing visual and interaction conventions.
- The code has been reviewed by you and properly tested. Run the affected
  stories or examples; screenshots or recordings are encouraged for UI changes.
- A pull request focuses on one thing and keeps the diff as small as practical.
  When using AI, ask it to avoid unrelated refactors, cleanup, or formatting.
  **Less is better.**

### Describe public API changes

A pull request that adds, changes or removes anything public — a type, a
function, a builder method, an action, a re-export, a JavaScript method or a
TypeScript declaration — lists it in the description under a `## Public API`
section, grouped by crate, with the signature as a reviewer would read it in
the docs. Say what each item is for in one line; a name alone is not enough.
The reviewer should be able to judge the API from the description without
reading the diff.

For each new item, also say which existing API it extends or why none can, the
words it shares with sibling components, and two or three mature projects that
do the same. Reviewers judge the shape first, against
[Public API design](website/docs/coding-guides.md#public-api-design): an API
that adds several concepts for one need, or a mode enum for a one-bit behavior,
is sent back even when it works.

Changes to existing public items go under `## Breaking Changes` with a `diff`
block showing the old and the new usage, even when the old form still
compiles. Additive changes are not breaking, but they are still listed.

Well-prepared pull requests are easier for us to review and may be merged very
quickly. If a contribution is already in good shape, maintainers may directly
help polish small details and move it forward.

Issues are always welcome, but when practical, we encourage you to try a fix
and open a pull request. Concrete code often communicates a problem more
efficiently than a long discussion. A pull request is still subject to review
and is not a guarantee that the proposed change will be accepted.

## API Compatibility

From 1.0, the published crates (`gpui-kit`, `gpui-base`, `gpui-component`,
`gpui-component-macros`, `gpui-kit-assets`, `gpui-webview`, `gpui-fps`,
`gpui-shell`) follow semantic versioning. Every pull request is checked against
these rules; the release notes of every version say how it affects applications.

### What the promise covers

- **Kit-owned API** is every public item a GPUI Kit crate defines: types,
  functions, builder methods, actions, traits, macros, Cargo features, theme
  schema keys, JavaScript methods and TypeScript declarations of `gpui-shell`.
  Within 1.x it stays source compatible: code that compiles against 1.0 keeps
  compiling against every later 1.x release.
- **Re-exported GPUI API** (`gpui_kit::*`: `App`, `Window`, `Entity`, `div()`,
  the styling methods and so on) is GPUI's API and follows GPUI's versioning.
  GPUI is still 0.x. The Kit does not promise that GPUI items never change; it
  promises *when* they may change and that every change is documented (see
  below).
- **Not covered**: items marked `#[doc(hidden)]`, items under a module or
  feature documented as unstable or internal, the exact pixels of the default
  styles, and private dependencies the Kit does not re-export.

### Rules for pull requests

1. **No breaking change to Kit-owned API in 1.x.** Do not remove, rename or
   change the signature of a public item, add a required trait method or an
   associated type, add a variant to an exhaustive public enum, add a field to a
   public struct with `pub` fields that is not `#[non_exhaustive]`, tighten a
   generic bound, or rename or remove a Cargo feature. If the change is needed,
   add the new form next to the old one and deprecate the old one.
2. **Deprecate, do not remove.** Mark the old item `#[deprecated(since = "1.x.0",
   note = "use ... instead")]` and keep it working until the next major version.
3. **Design types to grow.** Follow the "Public Data Types Across the Seam" rules
   in `docs/ARCHITECTURE.md`: private fields behind builders and readers, and
   `#[non_exhaustive]` with `Default` or a constructor on every public struct
   that has deliberate `pub` fields. Mark a new public enum `#[non_exhaustive]`
   when it may gain variants (as `IconName` is). Public enums that existed before
   1.0 without it are frozen: add behavior through new methods, builders or types
   instead of new variants.
4. **Visible behavior is part of the contract.** A fix that changes focus order,
   keyboard handling, emitted events, defaults or layout an application can
   observe is allowed in a minor release, but the pull request says so under
   `## Behavior Changes`, and the release notes list it. Prefer an opt-in for
   large behavior changes.
5. **Describe every API change.** List additions under `## Public API` and any
   change to an existing item under `## Breaking Changes` (see
   [Describe public API changes](#describe-public-api-changes)). Public API
   design is reviewed before the implementation is merged.
6. **Same API on both backends.** Every Kit API compiles and behaves the same on
   official GPUI and on GPUI Fast. Where the backends differ internally, absorb
   the difference in the Kit (with `cfg`) instead of exposing it.

### Upgrading GPUI and GPUI Fast

- Official GPUI is pinned exactly (`=x.y.z`) so an application that also
  depends on `gpui` resolves to the same runtime as the Kit.
- Moving to a GPUI release that changes any API an application can see —
  including re-exported items — happens **only in a 1.x minor release**, never
  in a patch release. The Kit's own API stays compatible across the upgrade.
- The release notes of that minor release have a `GPUI upgrade` section that
  lists the GPUI changes applications will see and the migration step for each,
  with a `diff` where code must change.
- A GPUI or GPUI Fast patch release with no API change (a bug or security fix)
  may ship in a Kit patch release.
- GPUI Fast only takes performance work and bug fixes, and keeps its API close to
  upstream GPUI so applications can switch backends with a Cargo feature.

### Other changes outside the Kit's control

Some changes come from outside the Kit even within 1.x. Keep them to minor
releases and name them in the release notes:

- raising the minimum supported Rust version, which follows the GPUI release in
  use;
- raising the minimum supported OS version or system library, when GPUI or a
  platform SDK requires it;
- upgrading a re-exported or public dependency (for example `lsp-types` or
  `tree-sitter`) to a new incompatible version.

If a security issue can only be fixed by breaking an API, the fix may ship in a
1.x release; its release notes explain the break and the migration.

### Checking a release

Before tagging, compare the public API of each crate with the previous release
(for example with `cargo semver-checks` or `cargo public-api diff`) under both
the default and the `gpui-fast` configuration. Any reported break is either
fixed or, for the exceptions above, documented in the release notes.

## Code Style

Before you start to write code, please read the existing code to follow the same coding style and code organization.

- Inspired by existing code or refer to macOS/Windows controls API design to name your functions, properties, structs etc.
- When writing or revising documentation in `website/`, follow the [Documentation Guide](docs/DOCUMENTATION.md) so pages stay scannable for humans and structured for AI agents, and update both `en` and `zh-CN` versions together.

## Development and Testing

### System dependencies

The `script` folder contains some useful scripts to help you set up the development environment.

To install the system dependencies, run the following script:

```bash
./script/bootstrap
```

For Windows, you can run the following command in PowerShell:

```powershell
.\script\install-window.ps1
```

### Accessibility-driven UI testing

When manual verification is needed for focus, keyboard, selection, menu, or
input behavior, use accessibility-driven interaction by default. See
[Accessibility-driven UI testing](docs/ACCESSIBILITY-UI-TESTING.md) for the
required Story app launch method, accessibility-tree workflow, and completion
evidence.

### Reviewing UI changes

When reviewing a UI or interaction change, check whether the UI tests exercise
the behavior claimed by the pull request, including its relevant states and
edge cases. If coverage is missing, describe the specific gap. Ask for a
focused manual check only when automated UI tests cannot exercise that scenario;
name the scenario and platform or integration to check. Do not request manual
checks for behavior already covered by automated UI tests. Examples that may
need platform verification include native input methods, operating-system
accessibility actions, system clipboard integration, and platform-specific
rendering.

### Run story

There are a lot of UI test cases in the `crates/story` folder, if you change the existing features you can run the tests to make sure they are working.

Use `cargo run` to run the complete story examples to display them all in a gallery of GPUI components.

```bash
cargo run
```

### Run single example

Standalone examples live in `examples/`. Run a package directly; see [the examples README](examples/README.md) for the available commands.

```bash
cargo run -p example-editor
```

## UI Guides

GPUI Component is inspired by macOS and Windows controls, combined with shadcn/ui design for a modern experience.

So please refer to the following UI guides when you design or change the UI components:

- [Apple Human Interface Guidelines](https://developer.apple.com/design/human-interface-guidelines/)
- [Microsoft Fluent Design System](https://learn.microsoft.com/en-us/windows/apps/design/)
- [shadcn/ui](https://ui.shadcn.com/)

### Rules

- Use `default` mouse cursor not `pointer` for buttons, unless it's a link button, we are building desktop apps, not web apps.
- Use `md` size for most cases and as the default.

## Profile the performance

When you change the rendering code, please profile the performance to make sure the FPS is still good.

You can use `MTL_HUD_ENABLED=1` environment variable to enable the Metal HUD to see the FPS and other performance metrics.

```bash
MTL_HUD_ENABLED=1 cargo run
```

> NOTE: Only available on macOS with Metal backend, and the FPS is up **limited your monitor refresh rate**, usually 60 or 120.

### Use Samply to profile the the performance

You can use [Samply](https://github.com/mstange/samply) to profile the performance of the application to get more detailed information.

```bash
samply record cargo run
```

Use `samply record` command to start rust development, and do some operations in the app that you want to profile, then stop the terminal with `ctrl-c`, then samply will open the browser to show the profile results.

## Release crates version

When we are ready to release a new version, please follow the steps below:

Before a release, verify the exact official GPUI family and Fast against the versions tested in CI. Separately verify the exact snapshot compatibility dependencies (the reqwest fork has its own version line). Update Cargo.lock along with the pins and repeat the Kit-only consumer check. Do not bump the compatibility libraries in isolation without checking the supported official runtime.

Follow [API Compatibility](#api-compatibility). A patch release may change
behavior, but must preserve source compatibility with the previous release,
including public struct literals and associated types, and must not move to a
GPUI release that changes API. Check the public APIs before tagging; defer
incompatible changes to the next major version rather than publishing them. A
GPUI upgrade goes in a minor release, with its changes and migration steps in
the release notes.

Publish `gpui-shell` after its workspace dependencies. Its QuickJS binding,
JIT runtime and standard modules must use matching crates.io releases, without
Git dependencies or a local compatibility facade.

### Use the script to bump the version(Recommended)

```bash
./script/bump-version.sh x.y.z
```

### Manually bump the version

1. Run `cargo set-version` to set the new version for all crates.

   ```bash
   cargo set-version x.y.z
   ```

2. Git Commit the changes with message `Bump vx.y.z`.
3. Create a new git tag with the version `vx.y.z` and push `main` branch and the tag to remote.

   ```bash
   git tag vx.y.z
   git push origin vx.y.z
   ```

4. Then GitHub Actions will automatically publish the crates to crates.io and create a new release in GitHub.
