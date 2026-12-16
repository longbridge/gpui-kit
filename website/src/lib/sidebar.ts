import { readdirSync, readFileSync, statSync } from 'node:fs';
import { extname, join, relative } from 'node:path';
import {
  DOCS_FALLBACK_GROUP_LABEL,
  DOCS_GROUPS,
  type DocsGroupDefinition,
} from './docs-taxonomy';

export interface SidebarItem {
  text: string;
  link?: string;
  items?: SidebarItem[];
  collapsed?: boolean;
}

export interface SidebarGeneratorConfig {
  /** Path relative to website/ root, e.g. "docs" */
  contentDir: string;
  /** Absolute URL prefix, e.g. "/gpui-component/docs" */
  baseUrl: string;
  /** Top-level group label (used when `groups` is not provided) */
  rootGroupText: string;
  /** If set, prepend this as the first item pointing to baseUrl */
  rootLinkText?: string;
  /** Read page labels from the matching files here, keeping content and order local. */
  labelContentDir?: string;
  /** Optional explicit grouping for top-level pages, preserving all URLs. */
  groups?: readonly DocsGroupDefinition[];
  /** Locale used to pick localized group labels when `groups` is set. */
  locale?: 'en' | 'zh-CN';
}

function parseFrontmatter(content: string): { title?: string; order?: number } {
  const match = content.match(/^---\r?\n([\s\S]*?)\r?\n---/);
  if (!match) return {};
  const raw = match[1];
  const title = raw.match(/^title:\s*(.+)$/m)?.[1]?.trim().replace(/^["']|["']$/g, '');
  // `\d+` alone never matched the values actually in use — they are negative
  // and often fractional (`-2.1`).
  const orderStr = raw.match(/^order:\s*(-?\d+(?:\.\d+)?)/m)?.[1];
  return {
    title,
    order: orderStr ? parseFloat(orderStr) : undefined,
  };
}

function titleFromHeading(content: string): string | undefined {
  const match = content.match(/^#\s+(.+)$/m);
  return match?.[1]?.trim();
}

function titleCase(name: string): string {
  return name
    .replace(/[-_]/g, ' ')
    .replace(/\b\w/g, (c) => c.toUpperCase());
}

function getFileTitle(filePath: string, content: string): string {
  const fm = parseFrontmatter(content);
  if (fm.title) return fm.title;
  const heading = titleFromHeading(content);
  if (heading) return heading;
  const name = filePath.split('/').pop()!.replace(/\.md$/, '');
  return titleCase(name);
}

/**
 * Sort weight for a page.
 *
 * The published site generates its sidebar with `vitepress-sidebar`, which
 * reads `order` as a magnitude — a page at `-1` leads and one at `-7` trails.
 * Every `order` in this repository was written against that behaviour, so the
 * same reading is what preserves the published order; sorting them as signed
 * numbers would reverse the section.
 */
function getFileOrder(content: string): number {
  const { order } = parseFrontmatter(content);
  return order === undefined ? 999 : Math.abs(order);
}

interface FileEntry {
  name: string;
  path: string;
  isDir: boolean;
  order: number;
  title: string;
  items?: FileEntry[];
}

function scanDir(dir: string, baseDir: string, labelDir?: string): FileEntry[] {
  let entries: FileEntry[];
  try {
    entries = readdirSync(dir).map((name) => {
      const fullPath = join(dir, name);
      const relPath = relative(baseDir, fullPath);
      const isDir = statSync(fullPath).isDirectory();
      if (isDir) {
        const children = scanDir(fullPath, baseDir, labelDir);
        return { name, path: relPath, isDir: true, order: 999, title: titleCase(name), items: children };
      }
      if (extname(name) !== '.md') return null;
      if (name === 'index.md') return null;
      let content = '';
      try { content = readFileSync(fullPath, 'utf-8'); } catch {}
      let labelContent = content;
      if (labelDir) {
        // A missing English counterpart falls back to the filename, never to a localized heading.
        try { labelContent = readFileSync(join(labelDir, relPath), 'utf-8'); } catch { labelContent = ''; }
      }
      return {
        name,
        path: relPath,
        isDir: false,
        order: getFileOrder(content),
        title: getFileTitle(relPath, labelContent),
      };
    }).filter(Boolean) as FileEntry[];
  } catch {
    return [];
  }
  return entries;
}

function entriesToSidebarItems(
  entries: FileEntry[],
  baseUrl: string,
  isComponentsDir = false
): SidebarItem[] {
  const dirs = entries.filter((e) => e.isDir);
  const files = entries.filter((e) => !e.isDir);

  const CATALOG_DIRS = ['components', 'primitives'];
  const catalogDir = dirs.find((d) => CATALOG_DIRS.includes(d.name.toLowerCase()));
  const otherDirs = dirs.filter((d) => d !== catalogDir);

  // Sort non-catalog items by order then name
  const sortByOrder = (a: FileEntry, b: FileEntry) =>
    a.order !== b.order ? a.order - b.order : a.name.localeCompare(b.name, 'en');

  files.sort(sortByOrder);
  otherDirs.sort(sortByOrder);

  const fileItems: SidebarItem[] = files.map((f) => ({
    text: f.title,
    link: `${baseUrl}/${f.path.replace(/\.md$/, '')}`,
    collapsed: false,
  }));

  const otherDirItems: SidebarItem[] = otherDirs.map((d) => ({
    text: d.title,
    collapsed: false,
    items: entriesToSidebarItems(d.items ?? [], baseUrl),
  }));

  let result: SidebarItem[] = [...fileItems, ...otherDirItems];

  if (catalogDir) {
    const catalogItems = (catalogDir.items ?? [])
      .filter((e) => !e.isDir)
      .sort((a, b) => a.title.localeCompare(b.title, 'en', { sensitivity: 'base' }))
      .map((f) => ({
        text: f.title,
        link: `${baseUrl}/${f.path.replace(/\.md$/, '')}`,
        collapsed: false,
      }));

    const label = catalogDir.name.toLowerCase() === 'primitives' ? 'Primitives' : 'Components';
    result.push({
      text: label,
      collapsed: false,
      items: catalogItems,
    });
  }

  return result;
}

function flattenLinkedItems(items: SidebarItem[]): SidebarItem[] {
  const flat: SidebarItem[] = [];
  for (const item of items) {
    if (item.link) flat.push(item);
    if (item.items) flat.push(...flattenLinkedItems(item.items));
  }
  return flat;
}

function normalizePath(path: string): string {
  const cleaned = path.replace(/\/+$/, '');
  return cleaned || '/';
}

/**
 * Returns the previous and next linked pages in sidebar order for the active
 * route, using the same longest-prefix match that highlights the active item.
 */
export function adjacentSidebarItems(
  items: SidebarItem[],
  currentPath: string,
): { prev?: SidebarItem; next?: SidebarItem } {
  const flat = flattenLinkedItems(items);
  const current = normalizePath(currentPath);

  let bestIndex = -1;
  let bestLength = -1;
  flat.forEach((item, index) => {
    if (!item.link) return;
    const link = normalizePath(item.link);
    const isMatch = current === link || current.startsWith(`${link}/`);
    if (isMatch && link.length > bestLength) {
      bestLength = link.length;
      bestIndex = index;
    }
  });

  if (bestIndex === -1) return {};
  return {
    prev: bestIndex > 0 ? flat[bestIndex - 1] : undefined,
    next: bestIndex < flat.length - 1 ? flat[bestIndex + 1] : undefined,
  };
}

export function generateSidebar(config: SidebarGeneratorConfig): SidebarItem[] {
  const entries = scanDir(config.contentDir, config.contentDir, config.labelContentDir);

  if (config.groups?.length) {
    const locale = config.locale ?? 'en';
    const bySlug = new Map<string, FileEntry>();
    const dirs: FileEntry[] = [];
    for (const entry of entries) {
      if (entry.isDir) {
        dirs.push(entry);
      } else {
        bySlug.set(entry.path.replace(/\.md$/, ''), entry);
      }
    }

    const used = new Set<string>();
    const groups: SidebarItem[] = [];

    for (const group of config.groups) {
      const groupItems: SidebarItem[] = [];
      for (const slug of group.slugs) {
        if (slug === 'index') {
          if (config.rootLinkText) {
            groupItems.push({
              text: config.rootLinkText,
              link: config.baseUrl,
              collapsed: false,
            });
          }
          continue;
        }
        const entry = bySlug.get(slug);
        if (!entry) continue;
        used.add(slug);
        groupItems.push({
          text: entry.title,
          link: `${config.baseUrl}/${slug}`,
          collapsed: false,
        });
      }
      if (groupItems.length > 0) {
        groups.push({
          text: group.label[locale],
          collapsed: false,
          items: groupItems,
        });
      }
    }

    const remainingEntries: FileEntry[] = [
      ...entries.filter((entry) => !entry.isDir && !used.has(entry.path.replace(/\.md$/, ''))),
      ...dirs,
    ];
    if (remainingEntries.length > 0) {
      groups.push({
        text: DOCS_FALLBACK_GROUP_LABEL[locale],
        collapsed: false,
        items: entriesToSidebarItems(remainingEntries, config.baseUrl),
      });
    }

    return groups;
  }

  const items = entriesToSidebarItems(entries, config.baseUrl);

  const rootGroup: SidebarItem = {
    text: config.rootGroupText,
    collapsed: false,
    items,
  };

  if (config.rootLinkText) {
    rootGroup.items = [
      { text: config.rootLinkText, link: config.baseUrl },
      ...(rootGroup.items ?? []),
    ];
  }

  return [rootGroup];
}

// Pre-generate sidebars at build time.
//
// Not `import.meta.url`: Astro rearranges server assets during the build, so
// walking up from this module's own location stopped landing on the content
// directories and every sidebar generated empty. Astro runs from the project
// root, which is the stable anchor. (`llms.ts` had the same fault.)
const WEBSITE_ROOT = process.cwd();
const BASE = (import.meta.env?.BASE_URL ?? '/').replace(/\/$/, '');

export const enDocsSidebar = generateSidebar({
  contentDir: join(WEBSITE_ROOT, 'docs'),
  baseUrl: `${BASE}/docs`,
  rootGroupText: 'GPUI Kit',
  rootLinkText: 'Overview',
  groups: DOCS_GROUPS,
  locale: 'en',
});

export const enShellSidebar = generateSidebar({
  contentDir: join(WEBSITE_ROOT, 'shell'),
  baseUrl: `${BASE}/shell`,
  rootGroupText: 'GPUI Shell',
  rootLinkText: 'Introduction',
});

export const enBaseSidebar = generateSidebar({
  contentDir: join(WEBSITE_ROOT, 'base'),
  baseUrl: `${BASE}/base`,
  rootGroupText: 'GPUI Base',
});

export const zhDocsSidebar = generateSidebar({
  contentDir: join(WEBSITE_ROOT, 'zh-CN/docs'),
  labelContentDir: join(WEBSITE_ROOT, 'docs'),
  baseUrl: `${BASE}/zh-CN/docs`,
  rootGroupText: 'GPUI Kit',
  rootLinkText: 'Overview',
  groups: DOCS_GROUPS,
  locale: 'zh-CN',
});

export const zhShellSidebar = generateSidebar({
  contentDir: join(WEBSITE_ROOT, 'zh-CN/shell'),
  labelContentDir: join(WEBSITE_ROOT, 'shell'),
  baseUrl: `${BASE}/zh-CN/shell`,
  rootGroupText: 'GPUI Shell',
  rootLinkText: 'Introduction',
});

export const zhBaseSidebar = generateSidebar({
  contentDir: join(WEBSITE_ROOT, 'zh-CN/base'),
  labelContentDir: join(WEBSITE_ROOT, 'base'),
  baseUrl: `${BASE}/zh-CN/base`,
  rootGroupText: 'GPUI Base',
});

export const enComponentSidebar = generateSidebar({
  contentDir: join(WEBSITE_ROOT, 'component'),
  baseUrl: `${BASE}/component`,
  rootGroupText: 'GPUI Component',
  rootLinkText: 'Components',
});

export const zhComponentSidebar = generateSidebar({
  contentDir: join(WEBSITE_ROOT, 'zh-CN/component'),
  labelContentDir: join(WEBSITE_ROOT, 'component'),
  baseUrl: `${BASE}/zh-CN/component`,
  rootGroupText: 'GPUI Component',
  rootLinkText: 'Components',
});
