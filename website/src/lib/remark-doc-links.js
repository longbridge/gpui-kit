import { dirname, relative, resolve, sep } from 'node:path';
import { visit } from 'unist-util-visit';
import { parseMarkdown, ROOT_CONTENT_LINK } from './doc-sources.js';

// VitePress rewrote in-repo links like `./assets.md` or `../base/index.md` to
// their published route. Astro leaves them as written, so every one of the 400+
// cross-references in the docs shipped as a dead `.md` link. This maps a link's
// target file back to the route that renders it.
//
// The content lives in directories that mirror the routes — `docs/x.md` is
// `/docs/x`, `zh-CN/base/y.md` is `/zh-CN/base/y` — so the route is just the
// path relative to the site root, minus the extension, with `index` dropped.

const SITE_ROOT = resolve(process.cwd());

// Links to real files (images, downloads) keep their extension and are left
// to Astro's asset handling.
const ASSET = /\.(?:png|jpe?g|gif|svg|webp|avif|ico|pdf|zip|gz|txt|json|toml|ya?ml|rs|css|js|mjs|ts)$/i;
const DOC_SECTION_ROUTE = /^\/(?:zh-CN\/)?(?:docs|component|base|shell)(?:\/|$)/;

function isExternal(url) {
  return /^[a-z][a-z\d+.-]*:/i.test(url) || url.startsWith('//');
}

/**
 * Resolve one documentation link destination from a source directory to its
 * published URL. Returns `undefined` when the link should be left unchanged.
 *
 * Pass `extension: '.md'` for raw Markdown endpoints so links target the
 * sibling `.md` routes (e.g. `/docs/installation.md`, `/component.md`); leave
 * `extension` empty for HTML pages and plain-text bundles.
 */
export function resolveDocLink(url, { fromDir, siteRoot = SITE_ROOT, base = '/', extension = '' }) {
  if (!url || isExternal(url) || url.startsWith('#')) return undefined;
  const prefix = base.replace(/\/+$/, '');

  // Sources are checked for site-root links to documentation, but released
  // snapshots predate that check. Keep their links inside the version being
  // built instead of sending the reader to the default version.
  if (ROOT_CONTENT_LINK.test(url)) {
    const hashAt = url.indexOf('#');
    const target = hashAt === -1 ? url : url.slice(0, hashAt);
    const hash = hashAt === -1 ? '' : url.slice(hashAt);
    if (ASSET.test(target)) return `${prefix}${url}` || '/';
    const hasMd = target.endsWith('.md');
    if (extension || hasMd) {
      const route = target.replace(/\.md$/, '').replace(/\/index$/, '').replace(/\/+$/, '') || '/';
      const suffix = extension && DOC_SECTION_ROUTE.test(route) ? extension : '';
      return `${prefix}${route}${suffix}${hash}`;
    }
    return `${prefix}${url}` || '/';
  }
  if (url.startsWith('/')) return undefined;

  const hashAt = url.indexOf('#');
  const target = hashAt === -1 ? url : url.slice(0, hashAt);
  const hash = hashAt === -1 ? '' : url.slice(hashAt);
  if (!target || ASSET.test(target)) return undefined;

  // Every relative link is resolved here rather than left to the browser or
  // HTTP client. Pages and `.md` endpoints are served without a trailing slash
  // (e.g. `/docs` and `/docs.md`, `/base/primitives` and `/base/primitives.md`),
  // so `./installation.md` or `accordion` would otherwise resolve against the
  // parent directory rather than the directory the source file sits in.
  const withoutExt = target.endsWith('.md') ? target.slice(0, -'.md'.length) : target;
  const rel = relative(siteRoot, resolve(fromDir, withoutExt));
  // A target outside the site directory has no route to point at.
  if (rel === '..' || rel.startsWith(`..${sep}`) || rel.startsWith('../')) return undefined;

  const normalized = rel ? `/${rel.split(sep).join('/')}`.replace(/\/index$/, '').replace(/\/+$/, '') : '';
  const route = normalized || '/';
  const suffix = extension && DOC_SECTION_ROUTE.test(route) ? extension : '';
  return `${prefix}${route}${suffix}${hash}`;
}

/**
 * Locate the exact character span of the raw URL destination inside a parsed
 * mdast `link` or `definition` node so rewriting leaves labels, titles, and
 * surrounding Markdown formatting untouched.
 */
function destinationSpan(source, node) {
  const start = node.position?.start?.offset;
  const end = node.position?.end?.offset;
  if (typeof start !== 'number' || typeof end !== 'number') return undefined;

  let cursor;
  if (node.type === 'link') {
    const lastChild = node.children?.[node.children.length - 1];
    const searchFrom = typeof lastChild?.position?.end?.offset === 'number'
      ? lastChild.position.end.offset
      : start;
    const sepIndex = source.indexOf('](', searchFrom);
    if (sepIndex === -1 || sepIndex >= end) return undefined;
    cursor = sepIndex + 2;
  } else if (node.type === 'definition') {
    let i = start + 1;
    while (i < end) {
      if (source[i] === '\\') {
        i += 2;
        continue;
      }
      if (source[i] === ']') break;
      i++;
    }
    if (i >= end || source[i] !== ']') return undefined;
    const colon = source.indexOf(':', i + 1);
    if (colon === -1 || colon >= end) return undefined;
    cursor = colon + 1;
  } else {
    return undefined;
  }

  while (cursor < end && /[ \t\r\n]/.test(source[cursor])) cursor++;
  if (cursor >= end) return undefined;

  if (source[cursor] === '<') {
    const innerStart = cursor + 1;
    let i = innerStart;
    while (i < end) {
      if (source[i] === '\\') {
        i += 2;
        continue;
      }
      if (source[i] === '>') return { start: innerStart, end: i };
      i++;
    }
    return undefined;
  }

  const destStart = cursor;
  let i = destStart;
  let parenDepth = 0;
  while (i < end) {
    const ch = source[i];
    if (ch === '\\') {
      i += 2;
      continue;
    }
    if (/[ \t\r\n]/.test(ch)) break;
    if (node.type === 'link') {
      if (ch === '(') {
        parenDepth++;
      } else if (ch === ')') {
        if (parenDepth === 0) break;
        parenDepth--;
      }
    }
    i++;
  }
  return i > destStart ? { start: destStart, end: i } : undefined;
}

/**
 * Rewrite internal documentation links in raw Markdown source (both inline
 * links and reference definitions), skipping fenced code blocks and inline code.
 */
export function rewriteDocLinks(source, options) {
  const edits = [];
  visit(parseMarkdown(source), (node) => {
    if ((node.type !== 'link' && node.type !== 'definition') || !node.url) return;
    const nextUrl = resolveDocLink(node.url, options);
    if (!nextUrl || nextUrl === node.url) return;
    const span = destinationSpan(source, node);
    if (span) edits.push({ ...span, nextUrl });
  });

  if (edits.length === 0) return source;
  edits.sort((a, b) => a.start - b.start);

  let out = '';
  let cursor = 0;
  for (const edit of edits) {
    if (edit.start < cursor) continue;
    out += source.slice(cursor, edit.start) + edit.nextUrl;
    cursor = edit.end;
  }
  return out + source.slice(cursor);
}

export function remarkDocLinks({ base = '/' } = {}) {
  return (tree, file) => {
    const from = file?.path ?? file?.history?.[0];
    if (!from) return;
    const fromDir = dirname(from);

    const rewrite = (node) => {
      const nextUrl = resolveDocLink(node.url, { fromDir, siteRoot: SITE_ROOT, base });
      if (nextUrl) node.url = nextUrl;
    };

    const walk = (node) => {
      if (node.type === 'link') rewrite(node);
      // `[text]: ./target.md` reference definitions carry a url too.
      if (node.type === 'definition') rewrite(node);
      for (const child of node.children ?? []) walk(child);
    };
    walk(tree);
  };
}
