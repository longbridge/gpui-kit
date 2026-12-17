import { readdirSync, readFileSync, statSync } from 'node:fs';
import { extname, join, relative, resolve } from 'node:path';
import { expandDocVariables } from './doc-variables.js';
import { DOCS_FALLBACK_GROUP_LABEL, DOCS_GROUPS } from './docs-taxonomy';

const SITE_TITLE = 'GPUI Kit';
const SITE_DESCRIPTION =
  'A comprehensive Rust framework for building fantastic, high-performance desktop apps with GPUI.';
const BASE_URL = (import.meta.env?.BASE_URL ?? '/').replace(/\/$/, '');

interface PageEntry {
  slug: string;
  title: string;
  url: string;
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

/** Keep the machine-readable documentation exports in step with the HTML footer. */
export function documentationLicenseNotice(lang: 'en' | 'zh-CN', source: string): string {
  if (lang === 'zh-CN') {
    return `文档许可：GPUI Kit 有权授权的原创正文与图示另以 CC BY 4.0 提供。复制或改编时请署名 GPUI Kit，链接原文（${source}）及 https://creativecommons.org/licenses/by/4.0/，并注明修改。代码示例与软件源码采用 Apache-2.0；第三方内容保留原许可；既有 Apache-2.0 使用权不受影响。`;
  }
  return `Documentation license: original prose and illustrations for which GPUI Kit holds licensing rights are also offered under CC BY 4.0. When copying or adapting, credit GPUI Kit, link the source (${source}) and https://creativecommons.org/licenses/by/4.0/, and indicate changes. Code examples and software source use Apache-2.0; third-party material retains its terms; existing Apache-2.0 permissions remain.`;
}

function documentationLicenseSummary(lang: 'en' | 'zh-CN', source: string): string {
  return lang === 'zh-CN'
    ? `许可：GPUI Kit 有权授权的正文与原创图示另适用 CC BY 4.0；引用请署名 GPUI Kit、链接 ${source} 与 https://creativecommons.org/licenses/by/4.0/ 并注明修改。代码示例适用 Apache-2.0。`
    : `License: GPUI Kit-authorized prose and original illustrations are also CC BY 4.0; credit GPUI Kit, link ${source} and https://creativecommons.org/licenses/by/4.0/, and indicate changes. Code examples use Apache-2.0.`;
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

function decodeHtmlEntities(text: string): string {
  return text
    .replace(/&lt;/g, '<')
    .replace(/&gt;/g, '>')
    .replace(/&quot;/g, '"')
    .replace(/&#39;|&apos;/g, "'")
    .replace(/&nbsp;/g, ' ')
    .replace(/&amp;/g, '&');
}

function inlineHtmlToMarkdown(html: string): string {
  return decodeHtmlEntities(
    html
      .replace(/<a\s+[^>]*href="([^"]+)"[^>]*>([\s\S]*?)<\/a>/gi, '[$2]($1)')
      .replace(/<code[^>]*>([\s\S]*?)<\/code>/gi, '`$1`')
      .replace(/<(?:strong|b)[^>]*>([\s\S]*?)<\/(?:strong|b)>/gi, '**$1**')
      .replace(/<(?:em|i)[^>]*>([\s\S]*?)<\/(?:em|i)>/gi, '*$1*')
      .replace(/<[^>]+>/g, ''),
  )
    .replace(/[ \t]*\r?\n[ \t]*/g, ' ')
    .replace(/[ \t]{2,}/g, ' ')
    .trim();
}

function extractSvgSummary(svgHtml: string): string {
  const aria = svgHtml.match(/<svg\b[^>]*\baria-label="([^"]+)"/i)?.[1];
  if (aria) return decodeHtmlEntities(aria).trim();

  const title = svgHtml.match(/<title\b[^>]*>([\s\S]*?)<\/title>/i)?.[1];
  const desc = svgHtml.match(/<desc\b[^>]*>([\s\S]*?)<\/desc>/i)?.[1];
  const parts = [title, desc]
    .filter((part): part is string => Boolean(part && part.trim()))
    .map((part) => decodeHtmlEntities(part).replace(/\s+/g, ' ').trim());
  if (parts.length === 2) return `${parts[0]} — ${parts[1]}`;
  return parts[0] ?? '';
}

function formatDiagramSummary(lang: 'en' | 'zh-CN', svgSummary: string, caption: string): string {
  const label = lang === 'zh-CN' ? '图示：' : 'Diagram: ';
  const lines: string[] = [];
  if (svgSummary) lines.push(`> **${label}**${svgSummary}`);
  if (caption && caption !== svgSummary) {
    if (lines.length > 0) lines.push('>');
    lines.push(lines.length > 0 ? `> ${caption}` : `> **${label}**${caption}`);
  }
  return lines.join('\n');
}

function convertHtmlPanelToMarkdown(panelHtml: string): string {
  const blocks: string[] = [];
  const tokenRe =
    /<pre\b[^>]*><code(?:\s+class="language-([^"]+)")?[^>]*>([\s\S]*?)<\/code><\/pre>|<ul\b[^>]*>([\s\S]*?)<\/ul>|<p\b[^>]*>([\s\S]*?)<\/p>/gi;
  let match: RegExpExecArray | null;
  while ((match = tokenRe.exec(panelHtml)) !== null) {
    const [, codeLang, codeHtml, ulHtml, pHtml] = match;
    if (codeHtml !== undefined) {
      const code = decodeHtmlEntities(codeHtml.replace(/<[^>]+>/g, '')).replace(/\s+$/, '');
      blocks.push('```' + (codeLang ?? '') + '\n' + code + '\n```');
    } else if (ulHtml !== undefined) {
      const items = [...ulHtml.matchAll(/<li\b[^>]*>([\s\S]*?)<\/li>/gi)]
        .map((m) => `- ${inlineHtmlToMarkdown(m[1])}`)
        .filter((line) => line.length > 2);
      if (items.length > 0) blocks.push(items.join('\n'));
    } else if (pHtml !== undefined) {
      const text = inlineHtmlToMarkdown(pHtml);
      if (text) blocks.push(text);
    }
  }
  return blocks.join('\n\n');
}

function replaceDocTabs(text: string): string {
  const marker = /<div\b[^>]*class="[^"]*\bdoc-tabs\b[^"]*"[^>]*>/i;
  let out = text;
  let match: RegExpExecArray | null;
  while ((match = marker.exec(out)) !== null) {
    const start = match.index;
    const tagRe = /<\/?div\b[^>]*>/gi;
    tagRe.lastIndex = start;
    let depth = 0;
    let end = -1;
    let tag: RegExpExecArray | null;
    while ((tag = tagRe.exec(out)) !== null) {
      if (tag[0].startsWith('</')) depth -= 1;
      else depth += 1;
      if (depth === 0) {
        end = tag.index + tag[0].length;
        break;
      }
    }
    if (end === -1) break;

    const block = out.slice(start, end);
    const labels = [...block.matchAll(/<label\b[^>]*>([\s\S]*?)<\/label>/gi)].map((m) =>
      inlineHtmlToMarkdown(m[1]),
    );
    const panels = [...block.matchAll(/<section\b[^>]*class="[^"]*\bdoc-tabs__panel\b[^"]*"[^>]*>([\s\S]*?)<\/section>/gi)].map(
      (m) => convertHtmlPanelToMarkdown(m[1]),
    );

    const rendered = panels
      .map((panel, index) => {
        const heading = labels[index] ? `### ${labels[index]}\n\n` : '';
        return `${heading}${panel}`.trim();
      })
      .filter(Boolean)
      .join('\n\n');

    out = out.slice(0, start) + rendered + out.slice(end);
  }
  return out;
}

function replaceTopLevelDetails(body: string, compactDetails: boolean): string {
  const lines = body.split('\n');
  const out: string[] = [];
  let inFence = false;
  let i = 0;

  while (i < lines.length) {
    const line = lines[i];
    if (/^[ \t]*```/.test(line)) {
      inFence = !inFence;
      out.push(line);
      i += 1;
      continue;
    }

    if (!inFence && /^[ \t]*<details\b/i.test(line)) {
      const start = i;
      let end = -1;
      for (let j = i; j < lines.length; j += 1) {
        if (/<\/details>/i.test(lines[j])) {
          end = j;
          break;
        }
      }
      if (end !== -1) {
        const block = lines.slice(start, end + 1).join('\n');
        const openTag = block.match(/<details\b([^>]*)>/i)?.[1] ?? '';
        const summaryOverride = compactDetails
          ? openTag.match(/\bdata-llms-summary="([^"]+)"/i)?.[1]
          : undefined;
        if (summaryOverride) {
          out.push(decodeHtmlEntities(summaryOverride).trim());
        } else {
          const inner = block
            .replace(/^\s*<details\b[^>]*>/i, '')
            .replace(/<\/details>\s*$/i, '')
            .trim();
          const summaryMatch = inner.match(/^<summary\b[^>]*>([\s\S]*?)<\/summary>/i);
          if (summaryMatch) {
            const title = inlineHtmlToMarkdown(summaryMatch[1]);
            const rest = inner.slice(summaryMatch[0].length).trim();
            out.push(rest ? `**${title}**\n\n${rest}` : `**${title}**`);
          } else if (inner) {
            out.push(inner);
          }
        }
        i = end + 1;
        continue;
      }
    }

    out.push(line);
    i += 1;
  }

  return out.join('\n');
}

function transformNonFenceChunk(chunk: string, lang: 'en' | 'zh-CN'): string {
  return replaceDocTabs(chunk)
    .replace(/<figure\b[^>]*>[\s\S]*?<\/figure>/gi, (figure) => {
      if (!/<svg\b/i.test(figure)) return figure;
      const firstSvg = figure.match(/<svg\b[\s\S]*?<\/svg>/i)?.[0] ?? '';
      const svgSummary = extractSvgSummary(firstSvg);
      const captionHtml = figure.match(/<figcaption\b[^>]*>([\s\S]*?)<\/figcaption>/i)?.[1] ?? '';
      const caption = captionHtml ? inlineHtmlToMarkdown(captionHtml) : '';
      return formatDiagramSummary(lang, svgSummary, caption);
    })
    .replace(/<svg\b[\s\S]*?<\/svg>/gi, (svg) => {
      const svgSummary = extractSvgSummary(svg);
      return svgSummary ? formatDiagramSummary(lang, svgSummary, '') : '';
    })
    .replace(/<!--[\s\S]*?-->/g, '');
}

/**
 * Prepares a page's Markdown body for LLM consumers while keeping the single
 * Markdown source intact for HTML:
 * - Always replaces inline `<figure>`/`<svg>` XML with concise text summaries
 *   from existing `aria-label`, `<title>`/`<desc>`, and `<figcaption>`.
 * - Always converts `<div class="doc-tabs">` HTML tabs into plain Markdown
 *   sections and strips HTML comment markers outside fenced code blocks.
 * - Handles `<details>` by consumer:
 *   - `compactDetails: true` (`/llms-full.txt`): replaces `<details data-llms-summary="...">`
 *     with its 1-line summary + source link, and unwraps other `<details>`.
 *   - `compactDetails: false` (single-page `*.md`): unwraps every `<details>`
 *     so an agent fetching one page directly receives complete, self-contained
 *     examples without an extra network hop.
 */
export function formatMarkdownForLlm(
  body: string,
  lang: 'en' | 'zh-CN' = 'en',
  options: { compactDetails?: boolean } = {},
): string {
  const afterDetails = replaceTopLevelDetails(body, options.compactDetails ?? false);
  const parts = afterDetails.split(/(^[ \t]*```[\s\S]*?^[ \t]*```[ \t]*$)/gm);
  const transformed = parts
    .map((part, index) => (index % 2 === 1 ? part : transformNonFenceChunk(part, lang)))
    .join('');

  return transformed.replace(/\n{3,}/g, '\n\n').trim();
}

/**
 * Cleans up markup a reader of the plain-text bundle cannot resolve:
 * HTML-only blocks (SVGs, folded recipes, tabs), VitePress container
 * fences, and in-repo `.md` links, which point at source paths rather than pages.
 */
function forPlainText(body: string, url: string, lang: 'en' | 'zh-CN'): string {
  const dir = url.replace(/\/[^/]*$/, '');
  return formatMarkdownForLlm(body, lang, { compactDetails: true })
    // `:::tip` / `::: warning Title` open a callout; `:::` closes it. Keep any
    // title as a plain line so the emphasis is not lost entirely.
    .replace(/^:::[ \t]*[a-z]+[ \t]*(.*)$/gim, (_, title: string) => (title.trim() ? `**${title.trim()}**` : ''))
    .replace(/^:::[ \t]*$/gm, '')
    .replace(/\]\(([^)]+?)\.md(#[^)]*)?\)/g, (whole: string, target: string, hash = '') => {
      if (/^[a-z][a-z\d+.-]*:/i.test(target) || target.startsWith('//')) return whole;
      const path = target.startsWith('/')
        ? target
        : new URL(target, `https://x${dir}/`).pathname.replace(/\/index$/, '');
      return `](${path}${hash})`;
    })
    .replace(/\n{3,}/g, '\n\n')
    .trim();
}

/**
 * Expands VitePress snippet imports (`<<< ../path.rs{rust}`) into fenced code,
 * so the bundle carries the source a reader of the page would see rather than
 * a path they cannot follow.
 */
export function expandSnippets(body: string, fileDir: string): string {
  return body.replace(/^<<<\s+(\S+?)(?:\{([^}]*)\})?[ \t]*$/gm, (whole, target: string, braces = '') => {
    const [rel] = target.split('#');
    const lang =
      braces.trim().split(/\s+/).find((part) => /^[a-z][\w+-]*$/i.test(part)) ??
      { rs: 'rust', ts: 'typescript', js: 'javascript', toml: 'toml' }[rel.split('.').pop()?.toLowerCase() ?? ''] ??
      '';
    try {
      const source = readFileSync(join(fileDir, rel), 'utf-8').replace(/\s+$/, '');
      return '```' + lang + '\n' + source + '\n```';
    } catch {
      return whole;
    }
  });
}

function scanDir(
  dir: string,
  baseDir: string,
  urlPrefix: string,
  recipePaths: Map<string, string[]>,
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
    try { stat = statSync(fullPath); } catch { continue; }

    if (stat.isDirectory()) {
      // `relPath` below is already relative to `baseDir`, so the prefix must
      // stay the tree's root — appending the directory here counted it twice
      // and repeated the nested directory in every URL.
      const sub = scanDir(fullPath, baseDir, urlPrefix, recipePaths);
      results.push(...sub);
    } else if (extname(name) === '.md') {
      let content = '';
      try { content = readFileSync(fullPath, 'utf-8'); } catch { continue; }

      const title =
        parseFrontmatterTitle(content) ||
        content.match(/^#\s+(.+)$/m)?.[1]?.trim() ||
        name.replace(/\.md$/, '');

      const rawRel = relative(baseDir, fullPath).replace(/\\/g, '/').replace(/\.md$/, '');
      const slug = rawRel === 'index' ? 'index' : rawRel.replace(/\/index$/, '');
      const relPath = rawRel.replace(/(?:^|\/)index$/, '');
      const url = `${BASE_URL}/${urlPrefix}/${relPath}`.replace(/\/+/g, '/').replace(/\/$/, '');
      const body = expandDocVariables(expandSnippets(bodyWithoutFrontmatter(content), dir));

      try {
        results.push({
          slug,
          title,
          url,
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
  locale: 'en' | 'zh-CN',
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

function renderLocaleIndex(
  websiteRoot: string,
  locale: 'en' | 'zh-CN',
  recipePaths: Map<string, string[]>,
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
      scanDir(join(websiteRoot, section.dir), join(websiteRoot, section.dir), section.prefix, recipePaths),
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
export function buildLlmsIndex(websiteRoot: string): string {
  const recipePaths = recipeDestinations(websiteRoot);
  const blocks = [
    ...renderLocaleIndex(websiteRoot, 'en', recipePaths),
    ...renderLocaleIndex(websiteRoot, 'zh-CN', recipePaths),
  ];

  return `# ${SITE_TITLE}\n\n> ${SITE_DESCRIPTION}\n\n${documentationLicenseNotice('en', 'https://gpui-kit.com')}\n\n${blocks.join('\n\n')}\n`;
}

export function buildLlmsContent(websiteRoot: string): string {
  const recipePaths = recipeDestinations(websiteRoot);
  const sections: Array<{ dir: string; prefix: string; isDocs?: boolean; locale: 'en' | 'zh-CN' }> = [
    { dir: join(websiteRoot, 'docs'), prefix: 'docs', isDocs: true, locale: 'en' },
    { dir: join(websiteRoot, 'component'), prefix: 'component', locale: 'en' },
    { dir: join(websiteRoot, 'base'), prefix: 'base', locale: 'en' },
    { dir: join(websiteRoot, 'shell'), prefix: 'shell', locale: 'en' },
    { dir: join(websiteRoot, 'zh-CN/docs'), prefix: 'zh-CN/docs', isDocs: true, locale: 'zh-CN' },
    { dir: join(websiteRoot, 'zh-CN/component'), prefix: 'zh-CN/component', locale: 'zh-CN' },
    { dir: join(websiteRoot, 'zh-CN/base'), prefix: 'zh-CN/base', locale: 'zh-CN' },
    { dir: join(websiteRoot, 'zh-CN/shell'), prefix: 'zh-CN/shell', locale: 'zh-CN' },
  ];

  const header = `# ${SITE_TITLE}\n\n> ${SITE_DESCRIPTION}\n\n${documentationLicenseNotice('en', 'https://gpui-kit.com')}\n\n---\n`;

  const pages: string[] = [];
  for (const { dir, prefix, isDocs, locale } of sections) {
    const rawEntries = scanDir(dir, dir, prefix, recipePaths);
    const entries = isDocs
      ? groupDocsEntries(rawEntries, locale).flatMap((group) => group.entries)
      : sortNonDocsEntries(rawEntries);
    for (const entry of entries) {
      const lang = entry.url.startsWith(`${BASE_URL}/zh-CN/`) ? 'zh-CN' : 'en';
      const body = forPlainText(withoutLeadingHeading(entry.body, entry.title), entry.url, lang);
      const provenance = entry.recipes.length
        ? `\n\n${TESTED_RECIPE_LABEL}: ${entry.recipes.join(', ')}`
        : '';
      const source = `https://gpui-kit.com${entry.url}`;
      pages.push(`# ${entry.title}\n\nSource: ${entry.url}${provenance}\n\n${documentationLicenseSummary(lang, source)}\n\n${body}`);
    }
  }

  return header + pages.join('\n\n---\n\n');
}
