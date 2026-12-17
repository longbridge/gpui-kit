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
}): Response {
  const absolute = join(process.cwd(), options.filePath);
  const source = readFileSync(absolute, 'utf-8');

  const front = [`url: ${options.route}.md`];
  if (options.description) front.push(`description: ${options.description}`);

  const lang = options.route.startsWith('/zh-CN/') ? 'zh-CN' : 'en';
  // Single-page `.md` endpoints strip visual HTML noise (SVG XML, radio tabs,
  // HTML comments) while unwrapping `<details>` so external agents fetching one
  // page directly still receive complete, self-contained examples.
  const body = formatMarkdownForLlm(
    expandDocVariables(expandSnippets(bodyWithoutFrontmatter(source), dirname(absolute))),
    lang,
    { compactDetails: false },
  );
  const notice = documentationLicenseNotice(lang, `https://gpui-kit.com${options.route}`);
  const text = `---\n${front.join('\n')}\n---\n\n${body.trimEnd()}\n\n> ${notice}\n`;

  return new Response(text, {
    headers: {
      'Content-Type': 'text/markdown; charset=utf-8',
      'Cache-Control': 'public, max-age=3600',
      ...(isLatestVersion ? {} : { 'X-Robots-Tag': 'noindex, nofollow' }),
    },
  });
}
