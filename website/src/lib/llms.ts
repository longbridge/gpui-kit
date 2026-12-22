import { readdirSync, readFileSync, statSync } from 'node:fs';
import { extname, join, relative, resolve } from 'node:path';
import { visit } from 'unist-util-visit';
import { parseMarkdown } from './doc-sources.js';
import { expandDocVariables } from './doc-variables.js';
import { DOCS_FALLBACK_GROUP_LABEL, DOCS_GROUPS } from './docs-taxonomy';
import { formatMarkdownForLlm } from './llms-format';
import { rewriteDocLinks } from './remark-doc-links.js';

export { formatMarkdownForLlm };

export type LlmsLocale = 'en' | 'zh-CN';
export type LlmsSection = 'docs' | 'component' | 'base' | 'shell';

export interface BuildLlmsContentOptions {
  locale?: LlmsLocale;
  section?: LlmsSection;
  base?: string;
}

export interface BuildLlmsIndexOptions {
  base?: string;
}

export interface ExpandSnippetsOptions {
  compact?: boolean;
  repoRoot?: string;
  pageMdUrl?: string;
  lang?: LlmsLocale;
}

const SITE_TITLE = 'GPUI Kit';
const SITE_DESCRIPTION: Record<LlmsLocale, string> = {
  en: 'A comprehensive Rust framework for building fantastic, high-performance desktop apps with GPUI.',
  'zh-CN': '基于 GPUI 的 Rust 桌面应用框架，用于构建高性能跨平台桌面应用。',
};
const SECTION_LABELS: Record<LlmsSection, Record<LlmsLocale, string>> = {
  docs: { en: 'Docs', 'zh-CN': '文档' },
  component: { en: 'GPUI Component', 'zh-CN': 'GPUI Component' },
  base: { en: 'GPUI Base', 'zh-CN': 'GPUI Base' },
  shell: { en: 'GPUI Shell', 'zh-CN': 'GPUI Shell' },
};
const ALL_SECTIONS: readonly LlmsSection[] = ['docs', 'component', 'base', 'shell'];
const BASE_URL = (import.meta.env?.BASE_URL ?? '/').replace(/\/+$/, '');

interface PageEntry {
  slug: string;
  title: string;
  url: string;
  fileDir: string;
  body: string;
  description?: string;
  recipes: string[];
}

interface RecipeInventoryEntry {
  id: string;
  documents: string[];
  trust: string;
}

const TESTED_RECIPE_LABEL = 'Tested consumer recipe';

const SNIPPET_LANG_BY_EXT: Record<string, string> = {
  rs: 'rust',
  ts: 'typescript',
  js: 'javascript',
  mjs: 'javascript',
  jsx: 'jsx',
  tsx: 'tsx',
  json: 'json',
  toml: 'toml',
  md: 'markdown',
  sh: 'bash',
  bash: 'bash',
  css: 'css',
  html: 'html',
  vue: 'vue',
  yml: 'yaml',
  yaml: 'yaml',
};

function normalizeBasePrefix(base?: string): string {
  return (base ?? BASE_URL).replace(/\/+$/, '');
}

function joinBaseUrl(basePrefix: string, path: string): string {
  return `${basePrefix}/${path}`.replace(/\/+/g, '/').replace(/\/$/, '') || '/';
}

/** Keep the machine-readable documentation exports in step with the HTML footer. */
export function documentationLicenseNotice(lang: 'en' | 'zh-CN', source: string): string {
  if (lang === 'zh-CN') {
    return `文档许可：GPUI Kit 有权授权的原创正文与图示另以 CC BY 4.0 提供。复制或改编时请署名 GPUI Kit，链接原文（${source}）及 https://creativecommons.org/licenses/by/4.0/，并注明修改。代码示例与软件源码采用 Apache-2.0；第三方内容保留原许可；既有 Apache-2.0 使用权不受影响。`;
  }
  return `Documentation license: original prose and illustrations for which GPUI Kit holds licensing rights are also offered under CC BY 4.0. When copying or adapting, credit GPUI Kit, link the source (${source}) and https://creativecommons.org/licenses/by/4.0/, and indicate changes. Code examples and software source use Apache-2.0; third-party material retains its terms; existing Apache-2.0 permissions remain.`;
}

function recipeDestinations(websiteRoot: string): Map<string, string[]> {
  const destinations = new Map<string, string[]>();
  try {
    const inventory = JSON.parse(
      readFileSync(join(websiteRoot, '..', 'examples/ai_recipes/recipes.json'), 'utf8'),
    ) as RecipeInventoryEntry[];
    for (const recipe of inventory) {
      if (recipe.trust !== TESTED_RECIPE_LABEL) continue;
      for (const document of recipe.documents) {
        const path = resolve(websiteRoot, '..', document);
        destinations.set(path, [...(destinations.get(path) ?? []), recipe.id]);
      }
    }
  } catch {
    // The website can still build when checked out independently of the recipes workspace.
  }
  return destinations;
}

function parseFrontmatterField(content: string, field: string): string | undefined {
  const match = content.match(/^---\r?\n([\s\S]*?)\r?\n---/);
  if (!match) return undefined;
  // A folded value (`description: >-`) continues on the indented lines below it.
  const folded = match[1].match(new RegExp(`^${field}:\\s*>-?\\s*\\n((?:[ \\t]+.*\\n?)+)`, 'm'));
  if (folded) return folded[1].split('\n').map((line) => line.trim()).filter(Boolean).join(' ');
  return match[1]
    .match(new RegExp(`^${field}:\\s*(.+)$`, 'm'))?.[1]
    ?.trim()
    .replace(/^["']|["']$/g, '');
}

function parseFrontmatterTitle(content: string): string | undefined {
  const match = content.match(/^---\r?\n([\s\S]*?)\r?\n---/);
  if (!match) return undefined;
  return match[1].match(/^title:\s*(.+)$/m)?.[1]?.trim().replace(/^["']|["']$/g, '');
}

export function bodyWithoutFrontmatter(content: string): string {
  return content.replace(/^---\r?\n[\s\S]*?\r?\n---\r?\n?/, '').trim();
}

/** The entry prints the title itself, so a leading `# Title` would repeat it. */
function withoutLeadingHeading(body: string, title: string): string {
  const match = body.match(/^#\s+(.+?)\s*(?:\r?\n|$)/);
  if (!match || match[1].trim() !== title.trim()) return body;
  return body.slice(match[0].length).trimStart();
}

function selectSnippetRegion(source: string, region: string): string | undefined {
  const escaped = region.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
  const start = new RegExp(`^.*#region\\s+${escaped}\\s*$`, 'm').exec(source);
  if (!start) return undefined;
  const after = source.slice(start.index + start[0].length);
  const end = new RegExp(`^.*#endregion\\s+${escaped}\\s*$`, 'm').exec(after);
  return (end ? after.slice(0, end.index) : after).replace(/^\r?\n/, '').trimEnd();
}

function formatCompactSnippetNote(
  repoPath: string,
  lineCount: number | undefined,
  pageMdUrl: string | undefined,
  lang: LlmsLocale,
): string {
  if (lang === 'zh-CN') {
    const countPart = lineCount !== undefined ? `的 ${lineCount} 行` : '的';
    const linkPart = pageMdUrl ? `；完整示例见 [${pageMdUrl}](${pageMdUrl})` : '';
    return `*(精简汇总中已省略来自 \`${repoPath}\` ${countPart}嵌入示例${linkPart}。)*`;
  }
  const lead =
    lineCount !== undefined
      ? `${lineCount}-line embedded example from \`${repoPath}\``
      : `Embedded example from \`${repoPath}\``;
  const linkPart = pageMdUrl ? `; read the full example in [${pageMdUrl}](${pageMdUrl})` : '';
  return `*(${lead} omitted in compact bundle${linkPart}.)*`;
}

function formatMarkdownDestination(url: string, title?: string | null): string {
  const needsAngles = /[\s()]/.test(url);
  const dest = needsAngles ? `<${url}>` : url;
  if (!title) return dest;
  const escapedTitle = title.replace(/\\/g, '\\\\').replace(/"/g, '\\"');
  return `${dest} "${escapedTitle}"`;
}

/**
 * Inlines page-local Markdown reference links (`[Entity]` / `[text][ref]`) and
 * removes their standalone `[ref]: url` definitions so concatenating multiple
 * pages into `llms-full.txt` never causes duplicate reference identifiers
 * across pages to override each other.
 */
function inlineReferenceLinks(markdown: string): string {
  // Fast path: skip full mdast parsing on pages with no reference definitions.
  if (!/^[ \t]{0,3}\[[^\]]+\]:[ \t]*\S/m.test(markdown)) return markdown;
  const tree = parseMarkdown(markdown);
  const defs = new Map<string, { url: string; title?: string | null }>();
  const edits: Array<{ start: number; end: number; replacement: string }> = [];

  visit(tree, (node: any) => {
    if (node.type === 'definition' && typeof node.identifier === 'string' && typeof node.url === 'string') {
      if (!defs.has(node.identifier)) {
        defs.set(node.identifier, { url: node.url, title: node.title });
      }
    }
  });

  if (defs.size === 0) return markdown;

  visit(tree, (node: any) => {
    const start = node.position?.start?.offset;
    const end = node.position?.end?.offset;
    if (typeof start !== 'number' || typeof end !== 'number') return;

    if (node.type === 'definition') {
      let removeEnd = end;
      while (removeEnd < markdown.length && (markdown[removeEnd] === ' ' || markdown[removeEnd] === '\t')) {
        removeEnd += 1;
      }
      if (markdown[removeEnd] === '\r') removeEnd += 1;
      if (markdown[removeEnd] === '\n') removeEnd += 1;
      edits.push({ start, end: removeEnd, replacement: '' });
      return;
    }

    if (node.type === 'linkReference' || node.type === 'imageReference') {
      const def = defs.get(node.identifier);
      if (!def) return;
      const dest = formatMarkdownDestination(def.url, def.title);

      if (node.type === 'imageReference') {
        const alt = (node.alt ?? '').replace(/\[/g, '\\[').replace(/\]/g, '\\]');
        edits.push({ start, end, replacement: `![${alt}](${dest})` });
        return;
      }

      let label: string;
      const children = node.children ?? [];
      if (
        children.length > 0 &&
        typeof children[0].position?.start?.offset === 'number' &&
        typeof children[children.length - 1].position?.end?.offset === 'number'
      ) {
        label = markdown.slice(
          children[0].position.start.offset,
          children[children.length - 1].position.end.offset,
        );
      } else {
        label = node.label ?? node.identifier;
      }
      edits.push({ start, end, replacement: `[${label}](${dest})` });
    }
  });

  if (edits.length === 0) return markdown;

  // Keep only non-overlapping edits (outer wins if any reference wraps another).
  edits.sort((a, b) => a.start - b.start || b.end - a.end);
  const filtered: typeof edits = [];
  let cursor = -1;
  for (const edit of edits) {
    if (edit.start < cursor) continue;
    filtered.push(edit);
    cursor = edit.end;
  }

  let out = markdown;
  for (let i = filtered.length - 1; i >= 0; i -= 1) {
    const { start, end, replacement } = filtered[i];
    out = out.slice(0, start) + replacement + out.slice(end);
  }
  return out;
}

/**
 * Cleans up markup a reader of the plain-text bundle cannot resolve:
 * HTML-only blocks (SVGs, folded recipes, tabs), VitePress container
 * fences, embedded showcase snippets, page-local reference definitions, and
 * in-repo relative links, which point at source paths rather than pages.
 */
function forPlainText(
  body: string,
  fileDir: string,
  websiteRoot: string,
  lang: LlmsLocale,
  pageMdUrl: string,
  basePrefix: string,
): string {
  const withoutCallouts = body
    // `:::tip` / `::: warning Title` open a callout; `:::` closes it. Keep any
    // title as a plain line so the emphasis is not lost entirely.
    .replace(/^:::[ \t]*[a-z]+[ \t]*(.*)$/gim, (_, title: string) => (title.trim() ? `**${title.trim()}**` : ''))
    .replace(/^:::[ \t]*$/gm, '');
  const rewritten = rewriteDocLinks(withoutCallouts, {
    fromDir: fileDir,
    siteRoot: websiteRoot,
    base: basePrefix || '/',
  });
  const withInlinedRefs = inlineReferenceLinks(rewritten);
  const withCompactSnippets = expandSnippets(withInlinedRefs, fileDir, {
    compact: true,
    repoRoot: resolve(websiteRoot, '..'),
    pageMdUrl,
    lang,
  });
  return formatMarkdownForLlm(expandDocVariables(withCompactSnippets), lang, {
    compactDetails: true,
  });
}

/**
 * Expands VitePress snippet imports (`<<< ../path.rs{rust}`) into fenced code
 * (default, used by standalone `.md` endpoints) or a concise 1-line reference
 * note (`options.compact: true`, used by `llms-full.txt` bundles).
 */
export function expandSnippets(
  body: string,
  fileDir: string,
  options: ExpandSnippetsOptions = {},
): string {
  const { compact = false, repoRoot, pageMdUrl, lang = 'en' } = options;

  return body.replace(/^<<<\s+(\S+?)(?:\{([^}]*)\})?[ \t]*$/gm, (whole, target: string, braces = '') => {
    const [rel, region] = target.split('#');
    const targetPath = resolve(fileDir, rel);

    let source: string | undefined;
    try {
      const raw = readFileSync(targetPath, 'utf-8');
      source = region ? selectSnippetRegion(raw, region) : raw;
    } catch {
      source = undefined;
    }

    if (compact) {
      const displayBase = repoRoot
        ? relative(repoRoot, targetPath).replace(/\\/g, '/')
        : rel.replace(/\\/g, '/');
      const displayPath = region ? `${displayBase}#${region}` : displayBase;
      const trimmed = source?.replace(/\s+$/, '');
      const lineCount = trimmed !== undefined ? (trimmed ? trimmed.split(/\r?\n/).length : 0) : undefined;
      return formatCompactSnippetNote(displayPath, lineCount, pageMdUrl, lang);
    }

    if (source === undefined) return whole;
    const codeLang =
      braces
        .trim()
        .split(/\s+/)
        .find((part) => /^[a-z][\w+-]*$/i.test(part) && !/^[\d,-]+$/.test(part)) ??
      SNIPPET_LANG_BY_EXT[rel.split('.').pop()?.toLowerCase() ?? ''] ??
      '';
    return '```' + codeLang + '\n' + source.replace(/\s+$/, '') + '\n```';
  });
}

function scanDir(
  dir: string,
  baseDir: string,
  urlPrefix: string,
  recipePaths: Map<string, string[]>,
  basePrefix: string,
): PageEntry[] {
  const results: PageEntry[] = [];
  let entries: string[];
  try {
    entries = readdirSync(dir);
  } catch {
    return results;
  }

  for (const name of entries) {
    const fullPath = join(dir, name);
    let stat: ReturnType<typeof statSync>;
    try {
      stat = statSync(fullPath);
    } catch {
      continue;
    }

    if (stat.isDirectory()) {
      // `relPath` below is already relative to `baseDir`, so the prefix must
      // stay the tree's root — appending the directory here counted it twice
      // and repeated the nested directory in every URL.
      const sub = scanDir(fullPath, baseDir, urlPrefix, recipePaths, basePrefix);
      results.push(...sub);
    } else if (extname(name) === '.md') {
      let content = '';
      try {
        content = readFileSync(fullPath, 'utf-8');
      } catch {
        continue;
      }

      const title =
        parseFrontmatterTitle(content) ||
        content.match(/^#\s+(.+)$/m)?.[1]?.trim() ||
        name.replace(/\.md$/, '');

      const rawRel = relative(baseDir, fullPath).replace(/\\/g, '/').replace(/\.md$/, '');
      const slug = rawRel === 'index' ? 'index' : rawRel.replace(/\/index$/, '');
      const relPath = rawRel.replace(/(?:^|\/)index$/, '');
      const url = joinBaseUrl(basePrefix, `${urlPrefix}/${relPath}`);
      const body = bodyWithoutFrontmatter(content);

      try {
        results.push({
          slug,
          title,
          url,
          fileDir: dir,
          body,
          description: parseFrontmatterField(content, 'description'),
          recipes: recipePaths.get(resolve(fullPath)) ?? [],
        });
      } catch (err) {
        console.warn(`[llms] skipping ${fullPath}:`, err);
      }
    }
  }
  return results;
}

function formatIndexLine(entry: PageEntry): string {
  return `- [${entry.title}](${entry.url}.md)${entry.description ? `: ${entry.description}` : ''}${
    entry.recipes.length ? ` — ${TESTED_RECIPE_LABEL}: ${entry.recipes.join(', ')}` : ''
  }`;
}

function sortNonDocsEntries(entries: PageEntry[]): PageEntry[] {
  return [...entries].sort((a, b) => {
    if (a.slug === 'index') return -1;
    if (b.slug === 'index') return 1;
    const aPrim = a.slug.startsWith('primitives/');
    const bPrim = b.slug.startsWith('primitives/');
    if (aPrim !== bPrim) return aPrim ? 1 : -1;
    return a.title.localeCompare(b.title, 'en') || a.url.localeCompare(b.url);
  });
}

function groupDocsEntries(
  entries: PageEntry[],
  locale: LlmsLocale,
): Array<{ heading: string; entries: PageEntry[] }> {
  const bySlug = new Map(entries.map((entry) => [entry.slug, entry]));
  const used = new Set<string>();
  const groups: Array<{ heading: string; entries: PageEntry[] }> = [];

  for (const group of DOCS_GROUPS) {
    const items: PageEntry[] = [];
    for (const slug of group.slugs) {
      const entry = bySlug.get(slug);
      if (!entry) continue;
      used.add(slug);
      items.push(entry);
    }
    if (items.length > 0) {
      groups.push({ heading: group.label[locale], entries: items });
    }
  }

  const remaining = entries
    .filter((entry) => !used.has(entry.slug))
    .sort((a, b) => a.title.localeCompare(b.title, 'en') || a.url.localeCompare(b.url));
  if (remaining.length > 0) {
    groups.push({ heading: DOCS_FALLBACK_GROUP_LABEL[locale], entries: remaining });
  }

  return groups;
}

function sectionHasPages(websiteRoot: string, locale: LlmsLocale, section: LlmsSection): boolean {
  const prefix = `${locale === 'zh-CN' ? 'zh-CN/' : ''}${section}`;
  const dir = join(websiteRoot, prefix);
  return scanDir(dir, dir, prefix, new Map(), '').length > 0;
}

function renderFullBundlesSection(websiteRoot: string, basePrefix: string): string {
  const bundleUrl = (path: string) => joinBaseUrl(basePrefix, path);
  const enSections = ALL_SECTIONS.filter((section) => sectionHasPages(websiteRoot, 'en', section));
  const zhSections = ALL_SECTIONS.filter((section) => sectionHasPages(websiteRoot, 'zh-CN', section));

  const lines: string[] = [
    '## Full Bundles',
    '',
    'Bundles omit long folded recipes and embedded showcase source files to stay compact; fetch any individual `.md` page below for complete, self-contained examples.',
    '',
  ];

  if (enSections.length > 0) {
    lines.push(`- English full bundle: [English full documentation](${bundleUrl('llms-full.txt')})`);
    lines.push(
      `- English layer bundles: ${enSections
        .map((section) => `[${SECTION_LABELS[section].en}](${bundleUrl(`${section}/llms-full.txt`)})`)
        .join(' · ')}`,
    );
  }
  if (zhSections.length > 0) {
    lines.push(
      `- Chinese (\`zh-CN\`) full bundle: [中文完整文档 (zh-CN)](${bundleUrl('zh-CN/llms-full.txt')})`,
    );
    lines.push(
      `- Chinese layer bundles: ${zhSections
        .map(
          (section) =>
            `[${SECTION_LABELS[section]['zh-CN']}](${bundleUrl(`zh-CN/${section}/llms-full.txt`)})`,
        )
        .join(' · ')}`,
    );
  }

  return lines.join('\n');
}

function renderLocaleIndex(
  websiteRoot: string,
  locale: LlmsLocale,
  recipePaths: Map<string, string[]>,
  basePrefix: string,
): string[] {
  const prefixBase = locale === 'zh-CN' ? 'zh-CN/' : '';
  const headingPrefix = locale === 'zh-CN' ? '###' : '##';
  const blocks: string[] = [];

  if (locale === 'zh-CN') {
    blocks.push('## 中文文档 (zh-CN)');
  }

  const docsEntries = scanDir(
    join(websiteRoot, `${prefixBase}docs`),
    join(websiteRoot, `${prefixBase}docs`),
    `${prefixBase}docs`,
    recipePaths,
    basePrefix,
  );
  for (const group of groupDocsEntries(docsEntries, locale)) {
    blocks.push(
      `${headingPrefix} ${locale === 'zh-CN' ? `文档 — ${group.heading}` : `Docs — ${group.heading}`}\n\n${group.entries.map(formatIndexLine).join('\n')}`,
    );
  }

  const otherSections: Array<{ dir: string; prefix: string; label: string }> = [
    { dir: `${prefixBase}component`, prefix: `${prefixBase}component`, label: 'GPUI Component' },
    { dir: `${prefixBase}base`, prefix: `${prefixBase}base`, label: 'GPUI Base' },
    { dir: `${prefixBase}shell`, prefix: `${prefixBase}shell`, label: 'GPUI Shell' },
  ];

  for (const section of otherSections) {
    const entries = sortNonDocsEntries(
      scanDir(
        join(websiteRoot, section.dir),
        join(websiteRoot, section.dir),
        section.prefix,
        recipePaths,
        basePrefix,
      ),
    );
    if (entries.length === 0) continue;
    blocks.push(`${headingPrefix} ${section.label}\n\n${entries.map(formatIndexLine).join('\n')}`);
  }

  return blocks;
}

/**
 * `llms.txt`: the site's table of contents, grouped by learning path and layer
 * so a model can locate the right `.md` page without scanning a flat list.
 */
export function buildLlmsIndex(
  websiteRoot: string,
  options: BuildLlmsIndexOptions = {},
): string {
  const basePrefix = normalizeBasePrefix(options.base);
  const recipePaths = recipeDestinations(websiteRoot);
  const blocks = [
    renderFullBundlesSection(websiteRoot, basePrefix),
    ...renderLocaleIndex(websiteRoot, 'en', recipePaths, basePrefix),
    ...renderLocaleIndex(websiteRoot, 'zh-CN', recipePaths, basePrefix),
  ];

  return `# ${SITE_TITLE}\n\n> ${SITE_DESCRIPTION.en}\n\n${documentationLicenseNotice('en', `https://gpui-kit.com${basePrefix}`)}\n\n${blocks.join('\n\n')}\n`;
}

export function buildLlmsContent(
  websiteRoot: string,
  options: BuildLlmsContentOptions = {},
): string {
  const locale: LlmsLocale = options.locale ?? 'en';
  const basePrefix = normalizeBasePrefix(options.base);
  const recipePaths = recipeDestinations(websiteRoot);
  const localePrefix = locale === 'zh-CN' ? 'zh-CN/' : '';
  const targetSections: readonly LlmsSection[] = options.section ? [options.section] : ALL_SECTIONS;

  const bundleTitle = options.section
    ? `${SITE_TITLE} — ${SECTION_LABELS[options.section][locale]}`
    : locale === 'zh-CN'
      ? `${SITE_TITLE} — 中文文档`
      : SITE_TITLE;

  const sourcePath = options.section
    ? joinBaseUrl(basePrefix, `${localePrefix}${options.section}`)
    : locale === 'zh-CN'
      ? joinBaseUrl(basePrefix, 'zh-CN')
      : basePrefix;
  const sourceUrl = `https://gpui-kit.com${sourcePath}`;

  const header = `# ${bundleTitle}\n\n> ${SITE_DESCRIPTION[locale]}\n\n${documentationLicenseNotice(locale, sourceUrl)}\n\n---\n\n`;

  const pages: string[] = [];
  for (const section of targetSections) {
    const prefix = `${localePrefix}${section}`;
    const dir = join(websiteRoot, prefix);
    const rawEntries = scanDir(dir, dir, prefix, recipePaths, basePrefix);
    const entries =
      section === 'docs'
        ? groupDocsEntries(rawEntries, locale).flatMap((group) => group.entries)
        : sortNonDocsEntries(rawEntries);

    for (const entry of entries) {
      const body = forPlainText(
        withoutLeadingHeading(entry.body, entry.title),
        entry.fileDir,
        websiteRoot,
        locale,
        `${entry.url}.md`,
        basePrefix,
      );
      const provenance = entry.recipes.length
        ? `\n\n${TESTED_RECIPE_LABEL}: ${entry.recipes.join(', ')}`
        : '';
      pages.push(`# ${entry.title}\n\nSource: ${entry.url}${provenance}\n\n${body}`);
    }
  }

  if (pages.length === 0) {
    return `${header.replace(/\n+---\n+$/, '')}\n`;
  }

  return `${header}${pages.join('\n\n---\n\n')}\n`;
}

/**
 * Serves a generated `llms-full.txt` bundle from an Astro static API route.
 */
export function llmsBundleResponse(
  options: BuildLlmsContentOptions = {},
  websiteRoot: string = process.cwd(),
): Response {
  // Not `import.meta.url`: Astro rearranges server assets during the build, so
  // the module's own location stops pointing at `src/pages` and walking up from
  // it produced a root with no markdown under it — the file built empty. Astro
  // runs from the project root, so that is the reliable anchor.
  const content = buildLlmsContent(websiteRoot, options);
  return new Response(content, {
    headers: {
      'Content-Type': 'text/plain; charset=utf-8',
      'Cache-Control': 'public, max-age=3600',
    },
  });
}
