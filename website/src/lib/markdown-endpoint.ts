import { readFileSync } from 'node:fs';
import { dirname, join } from 'node:path';
import {
  bodyWithoutFrontmatter,
  documentationLicenseNotice,
  expandSnippets,
  formatMarkdownForLlm,
} from './llms';
import { isLatestVersion } from './versions';
import { expandDocVariables } from './doc-variables.js';
import { rewriteDocLinks } from './remark-doc-links.js';

const BASE_URL = (import.meta.env?.BASE_URL ?? '/').replace(/\/$/, '');

/**
 * Serves a page's markdown at its own `.md` address, the way the published site
 * does — `/component/combobox.md` beside `/component/combobox`.
 * The frontmatter is replaced with the two fields a reader of the raw file
 * needs: where it lives, and what it covers.
 */
export function markdownResponse(options: {
  /** The entry's own path, relative to the project root. */
  filePath: string;
  /** Public route of the rendered page, e.g. `/component/combobox`. */
  route: string;
  description?: string;
  /** Override the website root when called outside Astro (e.g. unit tests). */
  siteRoot?: string;
  /** Override the base URL prefix (defaults to Astro's `BASE_URL`). */
  base?: string;
}): Response {
  const siteRoot = options.siteRoot ?? process.cwd();
  const base = options.base ?? (BASE_URL || '/');
  const basePrefix = base.replace(/\/+$/, '');
  const absolute = join(siteRoot, options.filePath);
  const fileDir = dirname(absolute);
  const source = readFileSync(absolute, 'utf-8');

  const front = [`url: ${basePrefix}${options.route}.md`];
  if (options.description) front.push(`description: ${options.description}`);

  const rewritten = rewriteDocLinks(bodyWithoutFrontmatter(source), {
    fromDir: fileDir,
    siteRoot,
    base,
    extension: '.md',
  });
  const lang = options.route.startsWith('/zh-CN/') ? 'zh-CN' : 'en';
  // Single-page `.md` endpoints strip visual HTML noise (SVG XML, radio tabs,
  // HTML comments) while unwrapping `<details>` so external agents fetching one
  // page directly still receive complete, self-contained examples.
  const body = formatMarkdownForLlm(expandDocVariables(expandSnippets(rewritten, fileDir)), lang, {
    compactDetails: false,
  });
  const notice = documentationLicenseNotice(lang, `https://gpui-kit.com${basePrefix}${options.route}`);
  const text = `---\n${front.join('\n')}\n---\n\n${body.trimEnd()}\n\n> ${notice}\n`;

  return new Response(text, {
    headers: {
      'Content-Type': 'text/markdown; charset=utf-8',
      'Cache-Control': 'public, max-age=3600',
      ...(isLatestVersion ? {} : { 'X-Robots-Tag': 'noindex, nofollow' }),
    },
  });
}
