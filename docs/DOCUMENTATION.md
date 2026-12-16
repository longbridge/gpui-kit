# Documentation Guide

This guide defines how GPUI Kit writes and organizes documentation in `website/`.
It applies to every documentation pull request, whether drafted by hand or with
AI assistance.

## Core Thesis: Readable by Humans and AI

GPUI Kit documentation serves two readers from the same source files:

1. **Humans** learning GPUI Kit, scanning for a task recipe, or looking up an API
   in the browser.
2. **AI agents** selecting pages from `/llms.txt`, reading individual `.md`
   endpoints, or consuming `/llms-full.txt`.

Human readability and AI accuracy are not in tension—they reinforce each other:

- **Humans** lose focus when a page dumps every caveat, edge case, and
  alternative backend into dense walls of prose before showing a working result.
- **AI agents** misapply rules when scope boundaries are buried in long
  paragraphs, when pages duplicate conflicting examples, or when `llms.txt`
  flattens unrelated topics into one alphabetical list.

Write clear, well-scoped, structured Markdown so a human can learn smoothly and
an agent can extract exact facts without guesswork.

## One Page, One Primary Role (Diátaxis)

Every page should know its primary role and stay faithful to it:

| Role | Reader's goal | What belongs here | Examples |
| --- | --- | --- | --- |
| **Tutorial** | Get a first working result and build intuition | A single happy path, short steps, immediate visible feedback, a clear mental model | `getting-started.md` |
| **How-to Guide** | Complete a specific practical task | Prerequisites, copyable commands, minimal working snippet, compact troubleshooting | `installation.md`, `assets.md`, `packaging.md`, `test.md` |
| **Explanation** | Understand how and why a mechanism works | Core mental model, visual diagram, contrast with adjacent concepts, one focused example | `entity.md`, `context.md`, `render.md`, `window.md` |
| **Reference** | Look up exact behavior, options, or rules | Structured tables, exact signatures, feature matrices, complete caveats | `component/*.md`, `base/**/*.md`, `faq.md`, `comparison.md` |

Do not turn a Tutorial into a defensive specification. If a beginner does not
need a detail to complete the task—such as direct `gpui-pre` dependency flags or
feature-unification subtleties—move it out of the critical path (into an
optional section at the bottom, a `<details>` block, or a dedicated Reference
or FAQ page) and link to it.

## Writing for Humans

1. **Lead with the outcome.** Open each page with 1–2 sentences saying what the
   reader will build, configure, or understand, plus when to skip the page.
2. **Keep paragraphs short.** Aim for 2–4 lines per paragraph. When explaining a
   sequence, use a numbered list. When comparing choices, features, or symptoms,
   use a Markdown table or bullets instead of a paragraph.
3. **Maintain a clear storyline.** Define a term the first time a reader meets
   it (for example `gpui-pre` or `Root`), or defer it until it is needed. Do not
   interrupt a newcomer's flow with internal repository workflows (such as
   overwriting `examples/hello_world/src/main.rs`) when they can run code in
   their own project.
4. **Do not duplicate canonical examples.** Put a complete example in one
   canonical page and link to it elsewhere so copies do not drift or force
   readers to read the same code twice.
5. **Show mental models visually.** Use theme-aware inline SVG diagrams (styled
   with `currentColor`, `var(--border)`, `var(--card)`, and `var(--data-2)` so
   light and dark modes stay crisp) rather than dense ASCII trees whenever a
   lifecycle or ownership diagram carries the concept.
6. **Use progressive disclosure.** Reserve callouts (`:::tip`, `:::note`,
   `:::warning`) for genuinely important guidance, and use native
   `<details><summary>` when an advanced note, fallback, or long compiled recipe
   would otherwise break the reading rhythm.

## Writing for AI Retrieval and Accuracy

1. **Make scope explicit.** State when a section applies (for example,
   *"Skip this if you depend on `gpui-kit`"* or *"Applies only to direct GPUI
   dependencies"*). Explicit scope stops agents from copying direct-GPUI
   workarounds into `gpui-kit` apps.
2. **Prefer structured facts over defensive prose.** Feature flags, parameter
   tables, lifecycle rules, and troubleshooting matrices parse cleanly for both
   eyes and models. Avoid filler transitions or repeating every caveat in every
   paragraph.
3. **Keep Markdown clean.** Standard headings, lists, tables, fenced code
   blocks, and `<details>` survive HTML rendering, `.md` endpoints, and
   `llms-full.txt` cleanly. Avoid unnecessary raw HTML markup.
4. **Keep tested recipes synchronized.** Load-bearing initialization and state
   patterns live in `examples/ai_recipes/` and are synced into docs via
   `script/check-ai-recipes`. Keep their `<!-- recipe:<id>:start/end -->`
   markers intact.
5. **Preserve shared discovery structure.** `website/src/lib/sidebar.ts` and
   `website/src/lib/llms.ts` share the same section taxonomy for `website/docs/`,
   so human navigation and `/llms.txt` expose the same learning order.

## Information Architecture and Links

- **Sidebar grouping:** `website/docs/` pages are grouped in `DOCS_GROUPS` in
  `website/src/lib/docs-taxonomy.ts` (consumed by both `sidebar.ts` and
  `llms.ts`) rather than flattened into a single list. When adding a new guide
  under `website/docs/`, add its slug to the matching group in `DOCS_GROUPS`
  instead of relying on arbitrary fractional `order` values.
- **Stable URLs and anchors:** Reorganizing navigation must not move page URLs
  or break inbound heading anchors (`#...`). Verify inbound links across
  `website/` before renaming any heading.
- **Relative links and version variables:** Link to other docs with relative
  `.md` paths (`[Entity](./entity.md)`) and use `{{gpui_kit_version}}` and
  `{{gpui_pre_version}}` instead of hard-coded versions. See
  [website/README.md](../website/README.md).
- **Bilingual parity (`en` + `zh-CN`):** Keep `website/docs/` and
  `website/zh-CN/docs/` aligned in structure, steps, anchors, and maturity
  labels. Keep canonical framework and API names (`Entity`, `Render`, `Context`,
  `gpui-kit`) in English while writing natural Chinese prose.

## Documentation PR Checklist

Before opening a documentation PR:

- [ ] Each changed page has one clear role (Tutorial, How-to, Explanation, or
      Reference) and no unnecessary detour in the main path.
- [ ] Paragraphs are short and scannable; options and comparisons use lists or
      tables rather than walls of prose.
- [ ] Every section states its scope clearly; advanced or direct-GPUI notes do
      not block `gpui-kit` beginners.
- [ ] Both `en` and `zh-CN` versions are updated together, with matching
      structure and maturity frontmatter.
- [ ] `bun run test:docs`, `bun run build`, `bun run test:seo`, and
      `bun run test:links` pass in `website/`, and `script/check-ai-recipes`
      passes if any recipe page changed.
