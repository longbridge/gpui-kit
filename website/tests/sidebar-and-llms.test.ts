import assert from 'node:assert/strict';
import { readdirSync } from 'node:fs';
import { join } from 'node:path';
import test from 'node:test';
import { DOCS_GROUPS } from '../src/lib/docs-taxonomy.ts';
import { buildLlmsIndex } from '../src/lib/llms.ts';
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
