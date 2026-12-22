# Documentation Guide

Rules for writing and maintaining documentation in `website/` (both `en` and `zh-CN`). Applies to all PRs—human or AI-assisted.

## 1. One Page, One Role (Diátaxis)

Every page has one primary job. Do not mix tutorial steps with exhaustive configuration specs.

| Role | Reader's goal | Belongs here | Examples |
| --- | --- | --- | --- |
| **Tutorial** | Get a first working result and core mental model | Single happy path, short steps, immediate feedback, diagram | `getting-started.md` |
| **How-to Guide** | Complete one practical task | Prerequisites, copyable commands, minimal snippet, short troubleshooting table | `installation.md`, `assets.md`, `packaging.md`, `test.md` |
| **Explanation** | Understand why and how a mechanism works | Mental model, diagram, comparison with adjacent concepts, one focused example | `entity.md`, `context.md`, `render.md`, `window.md` |
| **Reference** | Look up exact behavior, options, or caveats | Tables, signatures, feature matrices, complete constraints | `component/*.md`, `base/**/*.md`, `faq.md`, `comparison.md` |

Move out-of-scope details (such as `gpui-fast` backend tuning, `gpui-pre` snapshots, or direct-GPUI `font-kit` setup) to a dedicated Reference/FAQ page and leave a single link in the main path.

## 2. Scannability and Pruning

- **Lead with the outcome:** open with 1–2 sentences stating what the reader will build or learn and when to skip the page.
- **Short paragraphs:** keep prose to 2–4 lines. Use numbered lists for sequences and Markdown tables for options, comparisons, or troubleshooting.
- **Single source of truth:** put each setup step or canonical example on one page and link to it elsewhere. Never copy the same Cargo snippet or dependency explanation across `installation.md` and `getting-started.md`.
- **Migrate or delete—do not hide bloat in `<details>`:** never wrap outdated notes or out-of-scope configuration in `<details>` just to avoid deleting them. Reserve `<details>` for genuinely optional expansions on the same topic (for example, a long compiled recipe synced from `examples/ai_recipes/`).
- **Define terms on first use:** explain unfamiliar terms (`Root`, `Entity`, `gpui-pre`) when first introduced, or defer them to the linked page.

## 3. Three-Way Output from One Markdown Source

Keep one Markdown source file per page. The export pipeline (`website/src/lib/llms.ts`, `website/src/lib/llms-format.ts`, and `website/src/lib/markdown-endpoint.ts`) routes it to three outputs:

1. **HTML (humans):** renders full inline SVGs, interactive widgets, collapsible `<details>` examples, `doc-tabs`, and expanded `<<<` source snippets.
2. **Compact bundles (split by language and layer):** `/llms-full.txt` (English), `/zh-CN/llms-full.txt` (Chinese), and per-layer bundles (`/<layer>/llms-full.txt` and `/zh-CN/<layer>/llms-full.txt` for `docs`, `component`, `base`, `shell`), indexed at the top of `/llms.txt` (for sections present in that version) with one license notice in each bundle header. To protect global context budget, bundles replace `<details data-llms-summary="...">` with its 1-line summary (typically pointing to the source file) and embedded `<<<` source snippets (such as `base/primitives` showcases) with a 1-line note naming the repository path and linking the complete single-page `.md` endpoint.
3. **Complete page export (`/<page>.md`):** expands `<<<` source snippets and unwraps `<details>` into plain Markdown so an agent fetching a single page directly gets complete, self-contained examples without an extra network hop.

Across all LLM outputs, `website/src/lib/llms-format.ts` strips visual and interactive HTML noise: inline SVGs (converted to text summaries), `doc-tabs` (turned into Markdown headings), `<comparison-status>` badges, interactive HTML `<figure>`/`keybinding-demo` widgets, paired light/dark `<img>` diagrams (deduplicated into a single Markdown image preserving `alt` text and URL), raw `<a>` wrappers, and HTML comments.

Authoring rules for this pipeline:

- **Prefer Markdown over raw HTML:** use standard Markdown links and inline code instead of raw `<a>` or `<code>` tags; reserve HTML for custom widgets and `<details>`.
- **Inline SVG and image diagrams:** use theme-aware tokens (`currentColor`, `var(--border)`, `var(--card)`, `var(--data-2)`). Always provide `aria-label` (or `<title>` + `<desc>`) and `<figcaption>` (or `alt` on `<img>`) so `formatMarkdownForLlm` generates a crisp text summary.
- **Long folded recipes:** add `data-llms-summary="..."` on `<details>` when a long compiled snippet is already linked to its source file (e.g. `examples/ai_recipes/src/settings.rs`). Normal `<details>` blocks without `data-llms-summary` unwrap cleanly in both Markdown outputs so technical caveats are never dropped.
- **Explicit scope:** state when a rule applies (e.g., *"Applies only to direct `gpui-pre` dependencies; skip if you use `gpui-kit`"*).
- **Synced AI recipes:** keep `<!-- recipe:<id>:start/end -->` markers intact and run `script/check-ai-recipes` whenever a recipe page changes.

## 4. Navigation, Links, and Bilingual Parity

- **Shared taxonomy (`DOCS_GROUPS`):** add, reorder, or remove `website/docs/` pages in `DOCS_GROUPS` inside [`website/src/lib/docs-taxonomy.ts`](../website/src/lib/docs-taxonomy.ts). Both human navigation (`website/src/lib/sidebar.ts`) and AI discovery (`website/src/lib/llms.ts` for `/llms.txt` and `/llms-full.txt`) read from `DOCS_GROUPS`; [`website/tests/sidebar-and-llms.test.ts`](../website/tests/sidebar-and-llms.test.ts) enforces exact set and order parity.
- **Stable URLs and anchors:** reorganizing `DOCS_GROUPS` must not change page URLs or break inbound `#anchor` links. Check inbound links with `git grep` before renaming headings.
- **Variables and maturity:** follow the relative-link, `{{gpui_kit_version}}` / `{{gpui_pre_version}}` placeholder, and `maturity` rules in [`website/README.md`](../website/README.md#writing-documentation).
- **Bilingual parity (`en` + `zh-CN`):** update `website/docs/` and `website/zh-CN/docs/` together with identical page sets, structure, and `maturity`. Keep framework/API names (`Entity`, `Render`, `Context`, `gpui-kit`) in English with natural Chinese prose.

## 5. PR Checklist

- [ ] One Diátaxis role per changed page; advanced/direct-GPUI details live in Reference/FAQ with a one-line link.
- [ ] No duplicated setup blocks or examples across pages; no obsolete content hidden inside `<details>`.
- [ ] Prefer standard Markdown over raw HTML (`<a>`/`<code>`); inline SVGs and `<img>` diagrams carry accessible labels (`aria-label`/`alt`, `<figcaption>`), and long folded recipes carry `data-llms-summary`.
- [ ] New or moved `docs/` pages are updated in `DOCS_GROUPS` (`website/src/lib/docs-taxonomy.ts`).
- [ ] Both `en` and `zh-CN` are updated in lockstep, and all checks pass:
  - `bun run test:docs`, `bun run build`, `bun run test:seo`, and `bun run test:links` in `website/`
  - `script/check-ai-recipes` when any recipe page changed
