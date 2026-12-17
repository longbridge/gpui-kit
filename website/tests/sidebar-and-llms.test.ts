import assert from 'node:assert/strict';
import { readdirSync, readFileSync } from 'node:fs';
import { join } from 'node:path';
import test from 'node:test';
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
  assert.ok(compact.includes('> **Diagram: **Loop: Entity <View> -> render()'));
  assert.ok(compact.includes('> Events call `cx.notify()`.'));
  assert.ok(compact.includes('See [recipe](https://example.com/recipe.rs).'));
  assert.ok(!compact.includes('fn very_long()'));
  assert.ok(compact.includes('**Platform caveat**\n\nRequires Vulkan driver.'));
  assert.ok(compact.includes('```html\n<svg><rect /></svg>\n```'));
  assert.ok(!stripFencedCodeBlocks(compact).includes('<svg'));
  assert.ok(!stripFencedCodeBlocks(compact).includes('<details'));

  const complete = formatMarkdownForLlm(sample, 'en', { compactDetails: false });
  assert.ok(complete.includes('> **Diagram: **Loop: Entity <View> -> render()'));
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
  const full = buildLlmsContent(websiteRoot);
  assert.ok(full.includes('[Installation](/docs/installation)'));
  assert.ok(full.includes('[Getting Started](/docs/getting-started)'));
  assert.ok(!full.includes('](/installation)'));
  assert.ok(!full.includes('](/getting-started)'));

  assert.ok(full.includes('[Accordion](/base/primitives/accordion)'));
  assert.ok(!full.includes('](/base/accordion)'));

  assert.ok(full.includes('[Accordion](/component/accordion)'));
  assert.ok(!full.includes('](accordion)'));

  assert.ok(full.includes('[Context](/docs/context)'));
  assert.ok(!full.includes('](./context)'));
  assert.ok(full.includes('[Entity]: /docs/entity'));
  assert.ok(!full.includes('[Entity]: ./entity.md'));

  assert.ok(full.includes('](/zh-CN/docs/installation)'));
  assert.ok(!full.includes('](/zh-CN/installation)'));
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
