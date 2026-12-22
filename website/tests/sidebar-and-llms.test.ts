import assert from 'node:assert/strict';
import { mkdtempSync, mkdirSync, readdirSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import test from 'node:test';
import { contentFiles } from '../src/lib/doc-sources.js';
import { DOCS_GROUPS } from '../src/lib/docs-taxonomy.ts';
import {
  bodyWithoutFrontmatter,
  buildLlmsContent,
  buildLlmsIndex,
  formatMarkdownForLlm,
} from '../src/lib/llms.ts';
import { markdownResponse } from '../src/lib/markdown-endpoint.ts';
import { rewriteDocLinks } from '../src/lib/remark-doc-links.js';
import { adjacentSidebarItems, generateSidebar, type SidebarItem } from '../src/lib/sidebar.ts';

const websiteRoot = new URL('..', import.meta.url).pathname;

function listDocSlugs(dir: string): string[] {
  return readdirSync(join(websiteRoot, dir))
    .filter((name) => name.endsWith('.md'))
    .map((name) => name.slice(0, -3))
    .sort();
}

function flattenLinks(items: SidebarItem[]): string[] {
  const links: string[] = [];
  for (const item of items) {
    if (item.link) links.push(item.link);
    if (item.items) links.push(...flattenLinks(item.items));
  }
  return links;
}

function extractDocsLinksFromLlmsIndex(index: string, locale: 'en' | 'zh-CN'): string[] {
  const re =
    locale === 'en'
      ? /^- \[[^\]]+\]\((\/docs(?:\/[^)]+)?)\.md\)/gm
      : /^- \[[^\]]+\]\((\/zh-CN\/docs(?:\/[^)]+)?)\.md\)/gm;
  return [...index.matchAll(re)].map((m) => m[1]);
}

function stripFencedCodeBlocks(markdown: string): string {
  return markdown.replace(/^[ \t]*```[\s\S]*?^[ \t]*```[ \t]*$/gm, '');
}

test('DOCS_GROUPS has no duplicates, no stale slugs, and matches both en and zh-CN docs sets', () => {
  const allSlugs = DOCS_GROUPS.flatMap((group) => group.slugs);
  const seen = new Set<string>();
  const duplicates: string[] = [];
  for (const slug of allSlugs) {
    if (seen.has(slug)) duplicates.push(slug);
    seen.add(slug);
  }
  assert.deepEqual(duplicates, [], `Duplicate slugs in DOCS_GROUPS: ${duplicates.join(', ')}`);

  const enSlugs = listDocSlugs('docs');
  const zhSlugs = listDocSlugs('zh-CN/docs');
  assert.deepEqual(enSlugs, zhSlugs, 'website/docs and website/zh-CN/docs page sets must match');

  const sortedTaxonomy = [...seen].sort();
  assert.deepEqual(
    sortedTaxonomy,
    enSlugs,
    'DOCS_GROUPS slugs must exactly match website/docs/*.md (no missing or deleted pages)',
  );
});

test('human sidebar order matches llms.txt order for both locales', () => {
  const enSidebar = generateSidebar({
    contentDir: join(websiteRoot, 'docs'),
    baseUrl: '/docs',
    rootGroupText: 'GPUI Kit',
    rootLinkText: 'Overview',
    groups: DOCS_GROUPS,
    locale: 'en',
  });
  const zhSidebar = generateSidebar({
    contentDir: join(websiteRoot, 'zh-CN/docs'),
    labelContentDir: join(websiteRoot, 'docs'),
    baseUrl: '/zh-CN/docs',
    rootGroupText: 'GPUI Kit',
    rootLinkText: '概览',
    groups: DOCS_GROUPS,
    locale: 'zh-CN',
  });

  assert.equal(enSidebar.length, DOCS_GROUPS.length);
  assert.equal(zhSidebar.length, DOCS_GROUPS.length);
  assert.deepEqual(
    enSidebar.map((group) => group.text),
    DOCS_GROUPS.map((group) => group.label.en),
  );
  assert.deepEqual(
    zhSidebar.map((group) => group.text),
    DOCS_GROUPS.map((group) => group.label['zh-CN']),
  );

  const expectedEnLinks = DOCS_GROUPS.flatMap((group) =>
    group.slugs.map((slug) => (slug === 'index' ? '/docs' : `/docs/${slug}`)),
  );
  const expectedZhLinks = DOCS_GROUPS.flatMap((group) =>
    group.slugs.map((slug) => (slug === 'index' ? '/zh-CN/docs' : `/zh-CN/docs/${slug}`)),
  );

  const enSidebarLinks = flattenLinks(enSidebar);
  const zhSidebarLinks = flattenLinks(zhSidebar);
  assert.deepEqual(enSidebarLinks, expectedEnLinks);
  assert.deepEqual(zhSidebarLinks, expectedZhLinks);

  const index = buildLlmsIndex(websiteRoot);
  assert.deepEqual(extractDocsLinksFromLlmsIndex(index, 'en'), enSidebarLinks);
  assert.deepEqual(extractDocsLinksFromLlmsIndex(index, 'zh-CN'), zhSidebarLinks);

  const getStarted = index.indexOf('## Docs — Get Started');
  const coreConcepts = index.indexOf('## Docs — Core Concepts');
  const components = index.indexOf('## GPUI Component');
  const zhSection = index.indexOf('## 中文文档 (zh-CN)');
  assert.ok(getStarted > 0 && coreConcepts > getStarted && components > coreConcepts && zhSection > components);
});

test('adjacentSidebarItems walks smoothly across sidebar groups', () => {
  const sidebar = generateSidebar({
    contentDir: join(websiteRoot, 'docs'),
    baseUrl: '/docs',
    rootGroupText: 'GPUI Kit',
    rootLinkText: 'Overview',
    groups: DOCS_GROUPS,
    locale: 'en',
  });

  const first = adjacentSidebarItems(sidebar, '/docs');
  assert.equal(first.prev, undefined);
  assert.equal(first.next?.link, '/docs/installation');

  const acrossGroup = adjacentSidebarItems(sidebar, '/docs/getting-started');
  assert.equal(acrossGroup.prev?.link, '/docs/installation');
  assert.equal(acrossGroup.next?.link, '/docs/entity');

  const trailingSlash = adjacentSidebarItems(sidebar, '/docs/getting-started/');
  assert.equal(trailingSlash.next?.link, '/docs/entity');
});

test('formatMarkdownForLlm splits compact llms-full.txt vs complete single-page .md exports', () => {
  const sample = [
    '<figure class="mental-model-figure">',
    '  <svg viewBox="0 0 100 100" role="img" aria-label="Loop: Entity &lt;View&gt; -&gt; render()">',
    '    <rect x="0" y="0" width="100" height="100" />',
    '  </svg>',
    '  <figcaption>Events call <code>cx.notify()</code>.</figcaption>',
    '</figure>',
    '',
    '<details data-llms-summary="See [recipe](https://example.com/recipe.rs).">',
    '<summary>Long recipe</summary>',
    '',
    '```rust',
    'fn very_long() {}',
    '```',
    '</details>',
    '',
    '<details>',
    '<summary>Platform caveat</summary>',
    '',
    'Requires Vulkan driver.',
    '</details>',
    '',
    '```html',
    '<svg><rect /></svg>',
    '```',
  ].join('\n');

  const compact = formatMarkdownForLlm(sample, 'en', { compactDetails: true });
  assert.ok(compact.includes('> **Diagram:** Loop: Entity `<View>` -> render()'));
  assert.ok(compact.includes('> Events call `cx.notify()`.'));
  assert.ok(compact.includes('See [recipe](https://example.com/recipe.rs).'));
  assert.ok(!compact.includes('fn very_long()'));
  assert.ok(compact.includes('**Platform caveat**\n\nRequires Vulkan driver.'));
  assert.ok(compact.includes('```html\n<svg><rect /></svg>\n```'));
  assert.ok(!stripFencedCodeBlocks(compact).includes('<svg'));
  assert.ok(!stripFencedCodeBlocks(compact).includes('<details'));

  const complete = formatMarkdownForLlm(sample, 'en', { compactDetails: false });
  assert.ok(complete.includes('> **Diagram:** Loop: Entity `<View>` -> render()'));
  assert.ok(complete.includes('**Long recipe**'));
  assert.ok(complete.includes('fn very_long() {}'));
  assert.ok(complete.includes('**Platform caveat**\n\nRequires Vulkan driver.'));
  assert.ok(!stripFencedCodeBlocks(complete).includes('<svg'));
  assert.ok(!stripFencedCodeBlocks(complete).includes('<details'));
});

test('LLM exports keep compact llms-full.txt and complete noise-free single-page .md', () => {
  for (const [relPath, lang] of [
    ['docs/getting-started.md', 'en'],
    ['zh-CN/docs/getting-started.md', 'zh-CN'],
  ] as const) {
    const raw = bodyWithoutFrontmatter(readFileSync(join(websiteRoot, relPath), 'utf8'));
    const compact = formatMarkdownForLlm(raw, lang, { compactDetails: true });
    const complete = formatMarkdownForLlm(raw, lang, { compactDetails: false });

    for (const [mode, out] of [
      ['compact', compact],
      ['complete', complete],
    ] as const) {
      assert.ok(!out.includes('<svg'), `${relPath} (${mode}) must not contain raw SVG`);
      assert.ok(!out.includes('<details'), `${relPath} (${mode}) must not contain raw <details>`);
      assert.ok(!out.includes('<!-- recipe:'), `${relPath} (${mode}) must not leak HTML comment markers`);
      assert.ok(
        out.includes('examples/ai_recipes/src/settings.rs'),
        `${relPath} (${mode}) must keep canonical Settings recipe link`,
      );
    }

    assert.ok(!compact.includes('pub struct Settings'), `${relPath} compact export should omit long folded recipe`);
    assert.ok(complete.includes('pub struct Settings'), `${relPath} single-page .md should unwrap full recipe`);
    assert.ok(
      compact.length < raw.length * 0.5,
      `${relPath} compact export should cut over 50% of SVG/folded bloat (${compact.length} vs ${raw.length})`,
    );
    assert.ok(
      complete.length < raw.length * 0.8,
      `${relPath} single-page .md should strip SVG XML bloat (${complete.length} vs ${raw.length})`,
    );
  }

  const installRaw = bodyWithoutFrontmatter(readFileSync(join(websiteRoot, 'docs/installation.md'), 'utf8'));
  const installExported = formatMarkdownForLlm(installRaw, 'en', { compactDetails: false });
  assert.ok(!installExported.includes('doc-tabs__input'), 'installation LLM export must convert doc-tabs HTML');
  assert.ok(installExported.includes('### macOS') && installExported.includes('### Linux'));

  const fullBundle = buildLlmsContent(websiteRoot);
  const fullNoCode = stripFencedCodeBlocks(fullBundle);
  assert.ok(!/<svg\b/i.test(fullNoCode), 'llms-full.txt must not include raw inline <svg> outside code fences');
  assert.ok(!/<details\b/i.test(fullNoCode), 'llms-full.txt must not include raw <details> outside code fences');
});

test('markdown endpoints rewrite relative links against the source directory to .md routes', async () => {
  const docsIndex = await markdownResponse({
    filePath: 'docs/index.md',
    route: '/docs',
    siteRoot: websiteRoot,
  }).text();
  assert.ok(docsIndex.includes('[Installation](/docs/installation.md)'));
  assert.ok(docsIndex.includes('[Getting Started](/docs/getting-started.md)'));
  assert.ok(docsIndex.includes('[GPUI Component catalog](/component.md)'));
  assert.ok(docsIndex.includes('[GPUI Base](/base.md)'));
  assert.ok(docsIndex.includes('[FPS Monitor](/docs/fps.md#120-hz-is-a-frame-budget-not-a-refresh-promise)'));
  assert.ok(!docsIndex.includes('](./installation.md)'));
  assert.ok(!docsIndex.includes('](../component/index.md)'));

  const primitivesIndex = await markdownResponse({
    filePath: 'base/primitives/index.md',
    route: '/base/primitives',
    siteRoot: websiteRoot,
  }).text();
  assert.ok(primitivesIndex.includes('[Accordion](/base/primitives/accordion.md)'));
  assert.ok(!primitivesIndex.includes('](./accordion.md)'));

  const componentIndex = await markdownResponse({
    filePath: 'component/index.md',
    route: '/component',
    siteRoot: websiteRoot,
  }).text();
  assert.ok(componentIndex.includes('[Accordion](/component/accordion.md)'));
  assert.ok(!componentIndex.includes('](accordion)'));

  const contextDoc = await markdownResponse({
    filePath: 'docs/context.md',
    route: '/docs/context',
    siteRoot: websiteRoot,
  }).text();
  assert.ok(contextDoc.includes('[Entity]: /docs/entity.md'));
  assert.ok(!contextDoc.includes('[Entity]: ./entity.md'));

  const versionedDocsIndex = await markdownResponse({
    filePath: 'docs/index.md',
    route: '/docs',
    siteRoot: websiteRoot,
    base: '/versions/test/',
  }).text();
  assert.ok(versionedDocsIndex.includes('url: /versions/test/docs.md'));
  assert.ok(versionedDocsIndex.includes('[Installation](/versions/test/docs/installation.md)'));
  assert.ok(versionedDocsIndex.includes('[GPUI Component catalog](/versions/test/component.md)'));
});

test('llms-full.txt resolves index, extensionless, and reference links against source directories', () => {
  const fullEn = buildLlmsContent(websiteRoot);
  assert.ok(fullEn.includes('[Installation](/docs/installation)'));
  assert.ok(fullEn.includes('[Getting Started](/docs/getting-started)'));
  assert.ok(!fullEn.includes('](/installation)'));
  assert.ok(!fullEn.includes('](/getting-started)'));

  assert.ok(fullEn.includes('[Accordion](/base/primitives/accordion)'));
  assert.ok(!fullEn.includes('](/base/accordion)'));

  assert.ok(fullEn.includes('[Accordion](/component/accordion)'));
  assert.ok(!fullEn.includes('](accordion)'));

  assert.ok(fullEn.includes('[Context](/docs/context)'));
  assert.ok(!fullEn.includes('](./context)'));
  // Page-local reference definitions (such as `[Entity]: ./entity.md` in
  // `context.md`) are inlined in multi-page bundles so they never collide with
  // same-named definitions in earlier pages (like `entity.md`'s docs.rs link).
  const contextSection = fullEn
    .split('\n\n---\n\n')
    .find((page) => page.includes('Source: /docs/context'));
  assert.ok(contextSection, 'EN llms-full.txt should contain /docs/context');
  assert.ok(contextSection.includes('[Entity](/docs/entity)'));
  assert.ok(!contextSection.includes('[Entity]: ./entity.md'));
  assert.ok(!fullEn.includes('Source: /zh-CN/'), 'English llms-full.txt must not include zh-CN pages');

  const fullZh = buildLlmsContent(websiteRoot, { locale: 'zh-CN' });
  assert.ok(fullZh.includes('](/zh-CN/docs/installation)'));
  assert.ok(!fullZh.includes('](/zh-CN/installation)'));
  assert.ok(!fullZh.includes('Source: /docs/'), 'zh-CN llms-full.txt must not include English pages');
});

test('llms-full.txt splits by language and layer, indexes bundles in llms.txt, and states license once', () => {
  const index = buildLlmsIndex(websiteRoot);
  assert.ok(index.includes('## Full Bundles'));
  for (const path of [
    '/llms-full.txt',
    '/docs/llms-full.txt',
    '/component/llms-full.txt',
    '/base/llms-full.txt',
    '/shell/llms-full.txt',
    '/zh-CN/llms-full.txt',
    '/zh-CN/docs/llms-full.txt',
    '/zh-CN/component/llms-full.txt',
    '/zh-CN/base/llms-full.txt',
    '/zh-CN/shell/llms-full.txt',
  ]) {
    assert.ok(index.includes(`(${path})`), `llms.txt should link bundle ${path}`);
  }

  const versionedIndex = buildLlmsIndex(websiteRoot, { base: '/versions/test/' });
  assert.ok(versionedIndex.includes('(/versions/test/llms-full.txt)'));
  assert.ok(versionedIndex.includes('(/versions/test/zh-CN/docs/llms-full.txt)'));

  const enFull = buildLlmsContent(websiteRoot, { locale: 'en' });
  const zhFull = buildLlmsContent(websiteRoot, { locale: 'zh-CN' });
  assert.equal((enFull.match(/CC BY 4\.0/g) ?? []).length, 1, 'EN bundle should carry one header license notice');
  assert.equal((zhFull.match(/CC BY 4\.0/g) ?? []).length, 1, 'zh-CN bundle should carry one header license notice');
  assert.ok(!/^License: GPUI Kit-authorized/m.test(enFull));
  assert.ok(!/^许可：GPUI Kit/m.test(zhFull));

  const expectedRoutes = (locale: 'en' | 'zh-CN') =>
    contentFiles(websiteRoot)
      .filter((f) => (locale === 'zh-CN' ? f.startsWith('zh-CN/') : !f.startsWith('zh-CN/')))
      .map((f) => `/${f.replace(/\.md$/, '').replace(/(?:^|\/)index$/, '')}`)
      .sort();

  const extractBundleSources = (bundle: string) =>
    bundle
      .split('\n\n---\n\n')
      .slice(1)
      .map((page) => page.match(/^Source: (\S+)$/m)?.[1] ?? '')
      .filter(Boolean);

  for (const locale of ['en', 'zh-CN'] as const) {
    const fullBundle = locale === 'en' ? enFull : zhFull;
    const fullSources = extractBundleSources(fullBundle);
    assert.deepEqual(
      [...fullSources].sort(),
      expectedRoutes(locale),
      `${locale} llms-full.txt must contain the exact set of ${locale} documentation pages`,
    );

    const prefix = locale === 'zh-CN' ? '/zh-CN' : '';
    const combinedLayerSources: string[] = [];
    for (const section of ['docs', 'component', 'base', 'shell'] as const) {
      const bundle = buildLlmsContent(websiteRoot, { locale, section });
      const sources = extractBundleSources(bundle);
      assert.ok(sources.length > 0, `${locale}/${section} bundle should contain pages`);
      const expectedPrefix = `${prefix}/${section}`;
      for (const src of sources) {
        assert.ok(
          src === expectedPrefix || src.startsWith(`${expectedPrefix}/`),
          `${locale}/${section} bundle leaked page ${src}`,
        );
      }
      combinedLayerSources.push(...sources);
      assert.equal(
        (bundle.match(/CC BY 4\.0/g) ?? []).length,
        1,
        `${locale}/${section} bundle should carry one header license notice`,
      );
    }
    assert.deepEqual(
      combinedLayerSources,
      fullSources,
      `${locale} layer bundles combined must match full bundle in exact order`,
    );
  }
});

test('llms.txt omits empty layer bundles in historical snapshots (e.g. v0.6.0 layout)', () => {
  const tmp = mkdtempSync(join(tmpdir(), 'gpui-llms-hist-'));
  try {
    mkdirSync(join(tmp, 'docs/components'), { recursive: true });
    mkdirSync(join(tmp, 'zh-CN/docs/components'), { recursive: true });
    writeFileSync(join(tmp, 'docs/index.md'), '---\ntitle: Docs\n---\n# Docs\n');
    writeFileSync(join(tmp, 'docs/components/button.md'), '---\ntitle: Button\n---\n# Button\n');
    writeFileSync(join(tmp, 'zh-CN/docs/index.md'), '---\ntitle: 文档\n---\n# 文档\n');

    const index = buildLlmsIndex(tmp);
    assert.ok(index.includes('(/llms-full.txt)'));
    assert.ok(index.includes('(/docs/llms-full.txt)'));
    assert.ok(index.includes('(/zh-CN/llms-full.txt)'));
    assert.ok(index.includes('(/zh-CN/docs/llms-full.txt)'));
    assert.ok(!index.includes('/component/llms-full.txt'), 'empty component bundle must not be indexed');
    assert.ok(!index.includes('/base/llms-full.txt'), 'empty base bundle must not be indexed');
    assert.ok(!index.includes('/shell/llms-full.txt'), 'empty shell bundle must not be indexed');
  } finally {
    rmSync(tmp, { recursive: true, force: true });
  }
});

test('compact bundles summarize <<< showcase embeds while single-page .md endpoints expand full source', async () => {
  const enBaseBundle = buildLlmsContent(websiteRoot, { locale: 'en', section: 'base' });
  assert.ok(
    enBaseBundle.includes('crates/base/examples/showcase/components/accordion.rs'),
    'EN base bundle should reference accordion showcase repo path',
  );
  assert.ok(
    enBaseBundle.includes('[/base/primitives/accordion.md](/base/primitives/accordion.md)'),
    'EN base bundle should link complete single-page accordion.md',
  );
  assert.ok(
    !enBaseBundle.includes('pub(in super::super) fn accordion('),
    'EN base bundle should omit raw showcase implementation',
  );

  const enAccordionMd = await markdownResponse({
    filePath: 'base/primitives/accordion.md',
    route: '/base/primitives/accordion',
    siteRoot: websiteRoot,
  }).text();
  assert.ok(
    enAccordionMd.includes('pub(in super::super) fn accordion(') && enAccordionMd.includes('Accordion::new'),
    'Single-page /base/primitives/accordion.md should expand complete Rust showcase source',
  );

  const zhBaseBundle = buildLlmsContent(websiteRoot, { locale: 'zh-CN', section: 'base' });
  assert.ok(
    zhBaseBundle.includes('[/zh-CN/base/primitives/accordion.md](/zh-CN/base/primitives/accordion.md)'),
    'zh-CN base bundle should link complete single-page zh-CN accordion.md',
  );
  assert.ok(
    !zhBaseBundle.includes('pub(in super::super) fn accordion('),
    'zh-CN base bundle should omit raw showcase implementation',
  );

  const zhAccordionMd = await markdownResponse({
    filePath: 'zh-CN/base/primitives/accordion.md',
    route: '/zh-CN/base/primitives/accordion',
    siteRoot: websiteRoot,
  }).text();
  assert.ok(
    zhAccordionMd.includes('pub(in super::super) fn accordion(') && zhAccordionMd.includes('Accordion::new'),
    'Single-page /zh-CN/base/primitives/accordion.md should expand complete Rust showcase source',
  );
});

test('formatMarkdownForLlm normalizes HTML widgets losslessly and leaves zero raw HTML across all bundles', async () => {
  const sample = [
    'Legend: <comparison-status value="yes" decorative></comparison-status> Yes · <comparison-status value="partial" decorative></comparison-status> Partial · <comparison-status value="no" decorative></comparison-status> No.',
    '| Feature | <comparison-status value="yes"></comparison-status> | <comparison-status value="partial"></comparison-status> | <comparison-status value="no"></comparison-status> |',
    'Self-closing <comparison-status value="yes" /> keeps prose before <comparison-status value="no"></comparison-status>.',
    '',
    'Keep inline `<svg>` and `<comparison-status value="yes">` and `Entity<T>` untouched.',
    '',
    '```rust',
    'fn keep_blanks() {',
    '',
    '',
    '    let x = 1;',
    '}',
    '```',
    '',
    '<img class="architecture-light" src="/a-light.svg" alt="Architecture diagram">',
    '<img class="architecture-dark" src="/a-dark.svg" alt="Architecture diagram">',
    '',
    'See <a href="https://example.com" target="_blank" rel="noopener noreferrer"><code>demo</code></a>.',
  ].join('\n');

  const out = formatMarkdownForLlm(sample, 'en');
  assert.ok(out.includes('Legend: Yes · Partial · No.'));
  assert.ok(out.includes('| Feature | Yes | Partial | No |'));
  assert.ok(out.includes('Self-closing Yes keeps prose before No.'));
  assert.ok(out.includes('Keep inline `<svg>` and `<comparison-status value="yes">` and `Entity<T>` untouched.'));
  assert.ok(out.includes('fn keep_blanks() {\n\n\n    let x = 1;\n}'), 'fenced code blank lines must be preserved');
  assert.equal((out.match(/Architecture diagram/g) ?? []).length, 1, 'light/dark img pair should deduplicate');
  assert.ok(out.includes('![Architecture diagram](/a-light.svg)'), 'deduplicated img should preserve asset URL');
  assert.ok(out.includes('See [`demo`](https://example.com).'));

  // Auto-close unclosed code fences at EOF so historical snapshots never bleed
  // across page separators in concatenated bundles.
  const unclosedFence = formatMarkdownForLlm('Intro\n\n```rust\nfn dangling() {}', 'en');
  assert.equal(unclosedFence, 'Intro\n\n```rust\nfn dangling() {}\n```');

  // Chinese bold labels with trailing full-width colon must place `：` outside
  // `**...**` so CommonMark parses them as strong emphasis.
  const zhInstallMd = await markdownResponse({
    filePath: 'zh-CN/docs/installation.md',
    route: '/zh-CN/docs/installation',
    siteRoot: websiteRoot,
  }).text();
  assert.ok(zhInstallMd.includes('**Xcode Command Line Tools**：运行'));
  assert.ok(zhInstallMd.includes('**CMake 已加入 `PATH`**：在执行 Cargo'));

  // SVG summaries wrap generic angle-bracket types like `Entity<View>` in code
  // spans so CommonMark never parses `<View>` as raw HTML.
  const gettingStartedMd = await markdownResponse({
    filePath: 'docs/getting-started.md',
    route: '/docs/getting-started',
    siteRoot: websiteRoot,
  }).text();
  assert.ok(gettingStartedMd.includes('`Entity<View>`'));

  const comparisonMd = await markdownResponse({
    filePath: 'docs/comparison.md',
    route: '/docs/comparison',
    siteRoot: websiteRoot,
  }).text();
  assert.ok(comparisonMd.includes('Legend: Yes · Partial · No.'));
  assert.ok(comparisonMd.includes('| Code editor | Yes | Partial | Partial | Yes | Partial |'));

  const styleEn = await markdownResponse({
    filePath: 'docs/style.md',
    route: '/docs/style',
    siteRoot: websiteRoot,
  }).text();
  const styleZh = await markdownResponse({
    filePath: 'zh-CN/docs/style.md',
    route: '/zh-CN/docs/style',
    siteRoot: websiteRoot,
  }).text();
  assert.ok(styleEn.includes('[`items_center`](https://tailwindcss.com/docs/align-items)'));
  assert.ok(styleZh.includes('[`items_center`](https://tailwindcss.com/docs/align-items)'));

  const keybindingMd = await markdownResponse({
    filePath: 'docs/keybinding.md',
    route: '/docs/keybinding',
    siteRoot: websiteRoot,
  }).text();
  assert.ok(
    keybindingMd.includes(
      '> - **Window**\n>   - **Workspace** — Escape → ClearWorkspaceSelection\n>     - **Editor** — Escape → CloseEditorSearch\n>   - **Modal** — No Escape binding',
    ),
    'keybinding-demo should preserve nested focus tree hierarchy',
  );
  assert.ok(keybindingMd.includes('`CloseEditorSearch`') && keybindingMd.includes('`ClearWorkspaceSelection`'));

  const elementMd = await markdownResponse({
    filePath: 'docs/element.md',
    route: '/docs/element',
    siteRoot: websiteRoot,
  }).text();
  assert.ok(
    elementMd.includes('> **Diagram:** GPUI Element frame lifecycle') &&
      elementMd.includes('01. **request_layout**') &&
      elementMd.includes('02. **prepaint**') &&
      elementMd.includes('03. **paint**'),
  );

  const fpsMd = await markdownResponse({
    filePath: 'docs/fps.md',
    route: '/docs/fps',
    siteRoot: websiteRoot,
  }).text();
  assert.ok(
    fpsMd.includes('> **Diagram:** When GPUI needs a new drawing pass') &&
      fpsMd.includes('- **Idle:** No new element tree required') &&
      fpsMd.includes('- **Input:** Event → invalidation → draw') &&
      fpsMd.includes('- **Animation:** Requested frames while active'),
  );

  const codingGuidesMd = await markdownResponse({
    filePath: 'docs/coding-guides.md',
    route: '/docs/coding-guides',
    siteRoot: websiteRoot,
  }).text();
  assert.ok(
    codingGuidesMd.includes('![GPUI application architecture layers](/application-layers-light.svg'),
    'deduplicated diagram img should preserve accessible image URL in .md output',
  );

  for (const [filePath, route] of [
    ['docs/comparison.md', '/docs/comparison'],
    ['zh-CN/docs/comparison.md', '/zh-CN/docs/comparison'],
    ['docs/style.md', '/docs/style'],
    ['zh-CN/docs/style.md', '/zh-CN/docs/style'],
    ['docs/keybinding.md', '/docs/keybinding'],
    ['zh-CN/docs/keybinding.md', '/zh-CN/docs/keybinding'],
    ['docs/element.md', '/docs/element'],
    ['docs/fps.md', '/docs/fps'],
    ['docs/event.md', '/docs/event'],
    ['shell/performance.md', '/shell/performance'],
  ] as const) {
    const md = await markdownResponse({ filePath, route, siteRoot: websiteRoot }).text();
    const withoutCode = stripFencedCodeBlocks(md).replace(/`[^`\n]+`/g, '');
    const leaked = [...withoutCode.matchAll(/<([a-z][a-z0-9-]*)(?:\s[^>]*)?>/g)]
      .map((m) => m[1])
      .filter((tag) => !['http', 'https'].includes(tag));
    assert.deepEqual(leaked, [], `${route}.md leaked raw HTML tags: ${leaked.join(', ')}`);
  }

  for (const locale of ['en', 'zh-CN'] as const) {
    const bundle = buildLlmsContent(websiteRoot, { locale });
    const withoutCode = stripFencedCodeBlocks(bundle).replace(/`[^`\n]+`/g, '');
    const leaked = [...withoutCode.matchAll(/<([a-z][a-z0-9-]*)(?:\s[^>]*)?>/g)]
      .map((m) => m[1])
      .filter((tag) => !['http', 'https'].includes(tag));
    assert.deepEqual(leaked, [], `${locale} llms-full.txt leaked raw HTML tags: ${leaked.slice(0, 10).join(', ')}`);
  }
});

test('rewriteDocLinks preserves code, external links, titles, and non-doc root links', () => {
  const sample = [
    'See [Install](./installation.md "Setup") and [`Context<T>`](./context#top).',
    'Leave `[Fake](./installation.md)` and [Gallery](/gallery/) and [Web](https://example.com) and [Here](#local).',
    '',
    '```markdown',
    '[InCode](./installation.md)',
    '```',
    '',
    '[Entity]: ./entity.md "Entity Guide"',
  ].join('\n');

  const rewritten = rewriteDocLinks(sample, {
    fromDir: join(websiteRoot, 'docs'),
    siteRoot: websiteRoot,
    extension: '.md',
  });

  assert.equal(
    rewritten,
    [
      'See [Install](/docs/installation.md "Setup") and [`Context<T>`](/docs/context.md#top).',
      'Leave `[Fake](./installation.md)` and [Gallery](/gallery/) and [Web](https://example.com) and [Here](#local).',
      '',
      '```markdown',
      '[InCode](./installation.md)',
      '```',
      '',
      '[Entity]: /docs/entity.md "Entity Guide"',
    ].join('\n'),
  );
});
