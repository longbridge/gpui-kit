import assert from 'node:assert/strict';
import { readdirSync } from 'node:fs';
import { join } from 'node:path';
import test from 'node:test';
import { DOCS_GROUPS } from '../src/lib/docs-taxonomy.ts';
import { buildLlmsContent, buildLlmsIndex } from '../src/lib/llms.ts';
import { markdownResponse } from '../src/lib/markdown-endpoint.ts';
import { rewriteDocLinks } from '../src/lib/remark-doc-links.js';
import { adjacentSidebarItems, generateSidebar } from '../src/lib/sidebar.ts';

const websiteRoot = new URL('..', import.meta.url).pathname;

test('every docs page in both locales is placed in an explicit DOCS_GROUPS section', () => {
  const listed = new Set(DOCS_GROUPS.flatMap((group) => group.slugs));
  for (const dir of ['docs', 'zh-CN/docs']) {
    const files = readdirSync(join(websiteRoot, dir))
      .filter((name) => name.endsWith('.md'))
      .map((name) => name.slice(0, -3));
    const unlisted = files.filter((slug) => !listed.has(slug));
    assert.deepEqual(
      unlisted,
      [],
      `${dir} has pages missing from DOCS_GROUPS in src/lib/docs-taxonomy.ts: ${unlisted.join(', ')}`,
    );
  }
});

test('docs sidebars are grouped in reading order without dropping pages', () => {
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
  assert.equal(enSidebar[0].text, 'Get Started');
  assert.equal(zhSidebar[0].text, '快速开始');
  assert.equal(enSidebar[0].items?.[0]?.text, 'Overview');
  assert.equal(zhSidebar[0].items?.[0]?.text, '概览');
  assert.deepEqual(
    enSidebar[0].items?.map((item) => item.link),
    ['/docs', '/docs/installation', '/docs/getting-started'],
  );
  assert.deepEqual(
    zhSidebar[0].items?.map((item) => item.link),
    ['/zh-CN/docs', '/zh-CN/docs/installation', '/zh-CN/docs/getting-started'],
  );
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

test('llms.txt groups docs by learning path and keeps locales separated', () => {
  const index = buildLlmsIndex(websiteRoot);
  const getStarted = index.indexOf('## Docs — Get Started');
  const coreConcepts = index.indexOf('## Docs — Core Concepts');
  const components = index.indexOf('## GPUI Component');
  const zhSection = index.indexOf('## 中文文档 (zh-CN)');

  assert.ok(getStarted > 0, 'expected Get Started section in llms.txt');
  assert.ok(coreConcepts > getStarted, 'Core Concepts should follow Get Started');
  assert.ok(components > coreConcepts, 'Components should follow Docs');
  assert.ok(zhSection > components, 'zh-CN section should follow English sections');
  assert.ok(
    index.indexOf('/docs/getting-started.md') < index.indexOf('/docs/entity.md'),
    'Getting Started should appear before Entity',
  );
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
