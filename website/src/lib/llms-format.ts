type LlmLang = 'en' | 'zh-CN';

const ATTR_BODY = '(?:[^>"\']|"[^"]*"|\'[^\']*\')*';
const IMG_TAG_PATTERN = `<img\\b${ATTR_BODY}\\/?>`;

function decodeHtmlEntities(text: string): string {
  return text
    .replace(/&lt;/g, '<')
    .replace(/&gt;/g, '>')
    .replace(/&quot;/g, '"')
    .replace(/&#39;|&apos;/g, "'")
    .replace(/&nbsp;/g, ' ')
    .replace(/&mdash;/g, '—')
    .replace(/&ndash;/g, '–')
    .replace(/&middot;/g, '·')
    .replace(/&amp;/g, '&');
}

function getAttr(attrs: string, name: string): string | undefined {
  const match = attrs.match(new RegExp(`\\b${name}\\s*=\\s*(?:"([^"]*)"|'([^']*)')`, 'i'));
  if (!match) return undefined;
  return decodeHtmlEntities(match[1] ?? match[2] ?? '');
}

function hasClass(attrs: string, className: string): boolean {
  const cls = getAttr(attrs, 'class');
  if (!cls) return false;
  return cls.split(/\s+/).includes(className);
}

function inlineHtmlToMarkdown(html: string): string {
  return decodeHtmlEntities(
    html
      .replace(
        new RegExp(`<a\\b(${ATTR_BODY})>([\\s\\S]*?)<\\/a>`, 'gi'),
        (_whole, attrs: string, inner: string) => {
          const href = getAttr(attrs, 'href');
          if (!href) return inner;
          return `[${inner}](${href})`;
        },
      )
      .replace(/<code(?:\s[^>]*)?>([\s\S]*?)<\/code>/gi, '`$1`')
      .replace(/<(?:strong|b)(?:\s[^>]*)?>([\s\S]*?)<\/(?:strong|b)>/gi, (_m, inner: string) => {
        const trimmed = inner.trim();
        if (!trimmed) return '';
        const leadingSpace = /^\s/.test(inner) ? ' ' : '';
        const trailingSpace = /\s$/.test(inner) ? ' ' : '';
        // CommonMark rejects closing `**` after trailing punctuation when
        // followed directly by CJK or alphanumeric text (e.g. `**标题：**正文`).
        const punct = trimmed.match(/^(.*?)([：:；;，,。.!！?？]+)$/);
        if (punct && punct[1].trim()) {
          return `${leadingSpace}**${punct[1].trimEnd()}**${punct[2]}${trailingSpace}`;
        }
        return `${leadingSpace}**${trimmed}**${trailingSpace}`;
      })
      .replace(/<(?:em|i)(?:\s[^>]*)?>([\s\S]*?)<\/(?:em|i)>/gi, (_m, inner: string) =>
        inner.trim() ? `*${inner}*` : '',
      )
      .replace(/<[^>]+>/g, ''),
  )
    .replace(/[ \t]*\r?\n[ \t]*/g, ' ')
    .replace(/[ \t]{2,}/g, ' ')
    .trim();
}

function splitFencedCodeBlocks(
  text: string,
  options: { closeUnclosed?: boolean } = {},
): Array<{ isCodeFence: boolean; text: string }> {
  const lines = text.split('\n');
  const segments: Array<{ isCodeFence: boolean; text: string }> = [];
  let buffer: string[] = [];
  let fenceChar: '`' | '~' | null = null;
  let fenceLen = 0;

  const flush = (isCodeFence: boolean) => {
    if (buffer.length === 0) return;
    segments.push({ isCodeFence, text: buffer.join('\n') });
    buffer = [];
  };

  for (const line of lines) {
    if (fenceChar === null) {
      const open = line.match(/^[ \t]*(`{3,}|~{3,})(.*)$/);
      if (open && !(open[1][0] === '`' && open[2].includes('`'))) {
        flush(false);
        fenceChar = open[1][0] as '`' | '~';
        fenceLen = open[1].length;
        buffer.push(line);
        continue;
      }
      buffer.push(line);
    } else {
      buffer.push(line);
      const closeRe = new RegExp(`^[ \\t]*${fenceChar === '`' ? '`' : '~'}{${fenceLen},}[ \\t]*$`);
      if (closeRe.test(line)) {
        flush(true);
        fenceChar = null;
        fenceLen = 0;
      }
    }
  }

  if (fenceChar !== null && options.closeUnclosed) {
    // Auto-close an unclosed fence at EOF (e.g. historical snapshots such as
    // v0.6.0/v1.1.0 zh-CN Plot) so concatenating pages in llms-full.txt never
    // swallows the next page into a code block.
    buffer.push(fenceChar.repeat(fenceLen));
  }
  flush(fenceChar !== null);
  return segments;
}

function transformOutsideInlineCode(text: string, transform: (masked: string) => string): string {
  if (!text.includes('`')) return transform(text);

  let openSentinel = '\uE000';
  let closeSentinel = '\uE001';
  while (text.includes(openSentinel) || text.includes(closeSentinel)) {
    openSentinel += '\uE002';
    closeSentinel += '\uE003';
  }

  const spans: string[] = [];
  let masked = '';
  let i = 0;

  while (i < text.length) {
    if (text[i] === '`') {
      let backslashes = 0;
      for (let b = i - 1; b >= 0 && text[b] === '\\'; b -= 1) {
        backslashes += 1;
      }
      if (backslashes % 2 === 1) {
        masked += '`';
        i += 1;
        continue;
      }

      let tickCount = 0;
      while (i + tickCount < text.length && text[i + tickCount] === '`') {
        tickCount += 1;
      }

      let j = i + tickCount;
      let closeStart = -1;
      while (j < text.length) {
        if (text[j] === '\n') {
          let k = j + 1;
          while (k < text.length && (text[k] === ' ' || text[k] === '\t' || text[k] === '\r')) {
            k += 1;
          }
          if (k < text.length && text[k] === '\n') {
            break;
          }
        }
        if (text[j] === '`') {
          let run = 0;
          while (j + run < text.length && text[j + run] === '`') {
            run += 1;
          }
          if (run === tickCount) {
            closeStart = j;
            break;
          }
          j += run;
          continue;
        }
        j += 1;
      }

      if (closeStart !== -1) {
        const end = closeStart + tickCount;
        const idx = spans.length;
        spans.push(text.slice(i, end));
        masked += `${openSentinel}${idx}${closeSentinel}`;
        i = end;
        continue;
      }

      masked += text.slice(i, i + tickCount);
      i += tickCount;
      continue;
    }

    masked += text[i];
    i += 1;
  }

  const transformed = transform(masked);
  if (spans.length === 0) return transformed;

  const placeholderRe = new RegExp(`${openSentinel}(\\d+)${closeSentinel}`, 'g');
  return transformed.replace(placeholderRe, (_m, idx: string) => spans[Number(idx)] ?? '');
}

function findBalancedDivEnd(text: string, start: number): number {
  const tagRe = new RegExp(`<\\/?div\\b${ATTR_BODY}>`, 'gi');
  tagRe.lastIndex = start;
  let depth = 0;
  let tag: RegExpExecArray | null;
  while ((tag = tagRe.exec(text)) !== null) {
    if (tag[0].startsWith('</')) depth -= 1;
    else depth += 1;
    if (depth === 0) {
      return tag.index + tag[0].length;
    }
  }
  return -1;
}

function replaceBalancedDiv(
  text: string,
  openMarkerRe: RegExp,
  renderBlock: (blockHtml: string) => string,
): string {
  const marker = new RegExp(openMarkerRe.source, openMarkerRe.flags.includes('g') ? openMarkerRe.flags : `${openMarkerRe.flags}g`);
  let out = text;
  let searchFrom = 0;

  while (searchFrom < out.length) {
    marker.lastIndex = searchFrom;
    const match = marker.exec(out);
    if (!match) break;

    const start = match.index;
    const end = findBalancedDivEnd(out, start);
    if (end === -1) break;

    const block = out.slice(start, end);
    const rendered = renderBlock(block);
    out = out.slice(0, start) + rendered + out.slice(end);
    searchFrom = start + rendered.length;
  }

  return out;
}

function extractBalancedDivBlocks(html: string, openMarkerRe: RegExp): string[] {
  const marker = new RegExp(openMarkerRe.source, openMarkerRe.flags.includes('g') ? openMarkerRe.flags : `${openMarkerRe.flags}g`);
  const blocks: string[] = [];
  let searchFrom = 0;

  while (searchFrom < html.length) {
    marker.lastIndex = searchFrom;
    const match = marker.exec(html);
    if (!match) break;

    const start = match.index;
    const end = findBalancedDivEnd(html, start);
    if (end === -1) break;

    blocks.push(html.slice(start, end));
    searchFrom = end;
  }

  return blocks;
}

/**
 * Wrap bare generic-like tokens such as `Entity<View>` or `<View>` in inline
 * code so CommonMark does not parse `<View>` as a raw HTML tag and drop it.
 */
function wrapAngleBracketTypes(text: string): string {
  return transformOutsideInlineCode(text, (masked) =>
    masked.replace(
      /(?:\b[A-Za-z_][A-Za-z0-9_:]*)?<[A-Za-z][A-Za-z0-9_:, ]*(?:<[A-Za-z][A-Za-z0-9_:, ]*>)?[A-Za-z0-9_:, ]*>/g,
      (match) => `\`${match}\``,
    ),
  );
}

function extractSvgSummary(svgHtml: string): string {
  const openTag = svgHtml.match(new RegExp(`<svg\\b(${ATTR_BODY})>`, 'i'))?.[1] ?? '';
  const aria = getAttr(openTag, 'aria-label');
  if (aria && aria.trim()) return wrapAngleBracketTypes(aria.trim());

  const title = svgHtml.match(/<title\b[^>]*>([\s\S]*?)<\/title>/i)?.[1];
  const desc = svgHtml.match(/<desc\b[^>]*>([\s\S]*?)<\/desc>/i)?.[1];
  const parts = [title, desc]
    .filter((part): part is string => Boolean(part && part.trim()))
    .map((part) => decodeHtmlEntities(part).replace(/\s+/g, ' ').trim());
  const joined = parts.length === 2 ? `${parts[0]} — ${parts[1]}` : (parts[0] ?? '');
  return joined ? wrapAngleBracketTypes(joined) : '';
}

function diagramPrefix(lang: LlmLang): string {
  return lang === 'zh-CN' ? '**图示**：' : '**Diagram:** ';
}

function formatDiagramSummary(lang: LlmLang, svgSummary: string, caption: string): string {
  const prefix = diagramPrefix(lang);
  const lines: string[] = [];
  if (svgSummary) lines.push(`> ${prefix}${svgSummary}`);
  if (caption && caption !== svgSummary) {
    if (lines.length > 0) lines.push('>');
    lines.push(lines.length > 0 ? `> ${caption}` : `> ${prefix}${caption}`);
  }
  return lines.join('\n');
}

function formatBlockquoteSections(sections: string[][]): string {
  const nonEmpty = sections.filter((section) => section.length > 0);
  if (nonEmpty.length === 0) return '';
  return nonEmpty
    .map((section) => section.map((line) => (line ? `> ${line}` : '>')).join('\n'))
    .join('\n>\n');
}

function convertHtmlPanelToMarkdown(panelHtml: string): string {
  const blocks: string[] = [];
  const tokenRe =
    /<pre\b[^>]*><code(?:\s+class="language-([^"]+)")?[^>]*>([\s\S]*?)<\/code><\/pre>|<ul\b[^>]*>([\s\S]*?)<\/ul>|<ol\b[^>]*>([\s\S]*?)<\/ol>|<p\b[^>]*>([\s\S]*?)<\/p>/gi;
  let match: RegExpExecArray | null;
  while ((match = tokenRe.exec(panelHtml)) !== null) {
    const [, codeLang, codeHtml, ulHtml, olHtml, pHtml] = match;
    if (codeHtml !== undefined) {
      const code = decodeHtmlEntities(codeHtml.replace(/<[^>]+>/g, '')).replace(/\s+$/, '');
      blocks.push('```' + (codeLang ?? '') + '\n' + code + '\n```');
    } else if (ulHtml !== undefined) {
      const items = [...ulHtml.matchAll(/<li\b[^>]*>([\s\S]*?)<\/li>/gi)]
        .map((m) => `- ${inlineHtmlToMarkdown(m[1])}`)
        .filter((line) => line.length > 2);
      if (items.length > 0) blocks.push(items.join('\n'));
    } else if (olHtml !== undefined) {
      const items = [...olHtml.matchAll(/<li\b[^>]*>([\s\S]*?)<\/li>/gi)]
        .map((m, idx) => `${idx + 1}. ${inlineHtmlToMarkdown(m[1])}`)
        .filter((line) => line.replace(/^\d+\.\s*/, '').length > 0);
      if (items.length > 0) blocks.push(items.join('\n'));
    } else if (pHtml !== undefined) {
      const text = inlineHtmlToMarkdown(pHtml);
      if (text) blocks.push(text);
    }
  }
  return blocks.join('\n\n');
}

function replaceDocTabs(text: string, lang: LlmLang): string {
  const marker = new RegExp(`<div\\b${ATTR_BODY}class="[^"]*\\bdoc-tabs\\b[^"]*"${ATTR_BODY}>`, 'i');
  return replaceBalancedDiv(text, marker, (block) => {
    const labels = [...block.matchAll(/<label\b[^>]*>([\s\S]*?)<\/label>/gi)].map((m) =>
      inlineHtmlToMarkdown(m[1]),
    );
    const panelRe =
      /<section\b[^>]*class="[^"]*\bdoc-tabs__panel\b[^"]*"[^>]*>([\s\S]*?)<\/section>/gi;
    const panels = [...block.matchAll(panelRe)].map((m) => convertHtmlPanelToMarkdown(m[1]));

    const renderedPanels = panels
      .map((panel, index) => {
        const heading = labels[index] ? `### ${labels[index]}\n\n` : '';
        return `${heading}${panel}`.trim();
      })
      .filter(Boolean);

    const outsidePanels = block.replace(panelRe, '');
    const figures = [...outsidePanels.matchAll(/<figure\b[\s\S]*?<\/figure>/gi)]
      .map((m) => convertFigureToMarkdown(m[0], lang))
      .filter(Boolean);

    return [...renderedPanels, ...figures].join('\n\n');
  });
}

function formatBoldHeading(label: string, lang: LlmLang): string {
  return lang === 'zh-CN' ? `**${label}**：` : `**${label}:**`;
}

function formatBoldKeyValue(label: string, value: string, lang: LlmLang): string {
  return lang === 'zh-CN' ? `**${label}**：${value}` : `**${label}:** ${value}`;
}

function keybindingNodeIndent(dataNode: string | undefined): string {
  switch (dataNode?.trim().toLowerCase()) {
    case 'workspace':
    case 'modal':
      return '  ';
    case 'editor':
      return '    ';
    default:
      return '';
  }
}

function replaceKeybindingDemos(text: string, lang: LlmLang): string {
  const marker = new RegExp(
    `<div\\b${ATTR_BODY}class="[^"]*\\bkeybinding-demo\\b[^"]*"${ATTR_BODY}>`,
    'i',
  );
  const header = formatBoldHeading(lang === 'zh-CN' ? '优先级示例' : 'Precedence example', lang);

  return replaceBalancedDiv(text, marker, (block) => {
    const targetLabels = new Map<string, string>();
    for (const btn of block.matchAll(new RegExp(`<button\\b(${ATTR_BODY})>([\\s\\S]*?)<\\/button>`, 'gi'))) {
      const target = getAttr(btn[1], 'data-focus-target');
      const label = inlineHtmlToMarkdown(btn[2]);
      if (target && label) targetLabels.set(target, label);
    }

    const treeBlock = extractBalancedDivBlocks(
      block,
      new RegExp(`<div\\b${ATTR_BODY}class="[^"]*\\bkeybinding-demo__tree\\b[^"]*"${ATTR_BODY}>`, 'i'),
    )[0];
    const matchesBlock = extractBalancedDivBlocks(
      block,
      new RegExp(`<div\\b${ATTR_BODY}class="[^"]*\\bkeybinding-demo__matches\\b[^"]*"${ATTR_BODY}>`, 'i'),
    )[0];

    const sections: string[][] = [[header]];

    if (treeBlock) {
      const treeCaption =
        inlineHtmlToMarkdown(
          treeBlock.match(/<div\b[^>]*class="[^"]*\bkeybinding-demo__caption\b[^"]*"[^>]*>([\s\S]*?)<\/div>/i)?.[1] ??
            '',
        ) || (lang === 'zh-CN' ? 'Focus 路径' : 'Focus path');

      const nodeLines = [
        ...treeBlock.matchAll(
          new RegExp(
            `<div\\b(${ATTR_BODY}class="[^"]*\\bkeybinding-demo__node\\b[^"]*"${ATTR_BODY})>([\\s\\S]*?)<\\/div>`,
            'gi',
          ),
        ),
      ]
        .map((m) => {
          const indent = keybindingNodeIndent(getAttr(m[1], 'data-node'));
          const inner = m[2];
          const detailMatch = inner.match(/<span\b[^>]*>([\s\S]*?)<\/span>/i);
          if (detailMatch) {
            const name = inlineHtmlToMarkdown(inner.slice(0, detailMatch.index));
            const detail = inlineHtmlToMarkdown(detailMatch[1]);
            return name && detail
              ? `${indent}- **${name}** — ${detail}`
              : `${indent}- ${inlineHtmlToMarkdown(inner)}`;
          }
          const name = inlineHtmlToMarkdown(inner);
          return name ? `${indent}- **${name}**` : '';
        })
        .filter(Boolean);

      if (nodeLines.length > 0) {
        sections.push([formatBoldHeading(treeCaption, lang), ...nodeLines]);
      }
    }

    if (matchesBlock) {
      const matchesCaption =
        inlineHtmlToMarkdown(
          matchesBlock.match(
            /<div\b[^>]*class="[^"]*\bkeybinding-demo__caption\b[^"]*"[^>]*>([\s\S]*?)<\/div>/i,
          )?.[1] ?? '',
        ) || (lang === 'zh-CN' ? '匹配的快捷键' : 'Matching bindings');

      const resultBlocks = extractBalancedDivBlocks(
        matchesBlock,
        new RegExp(`<div\\b${ATTR_BODY}\\bdata-result=(?:"[^"]*"|'[^']*')${ATTR_BODY}>`, 'i'),
      );

      const resultLines = resultBlocks
        .map((resultHtml) => {
          const openAttrs = resultHtml.match(new RegExp(`<div\\b(${ATTR_BODY})>`, 'i'))?.[1] ?? '';
          const slug = getAttr(openAttrs, 'data-result') ?? '';
          const targetLabel =
            targetLabels.get(slug) ?? (slug ? slug[0].toUpperCase() + slug.slice(1) : '');

          const matchItems = [
            ...resultHtml.matchAll(
              /<div\b[^>]*class="[^"]*\bkeybinding-demo__match\b[^"]*"[^>]*>([\s\S]*?)<\/div>/gi,
            ),
          ]
            .map((m) => {
              const itemHtml = m[1];
              const rank = inlineHtmlToMarkdown(itemHtml.match(/<b\b[^>]*>([\s\S]*?)<\/b>/i)?.[1] ?? '');
              const action = inlineHtmlToMarkdown(
                itemHtml.match(/<span\b[^>]*>([\s\S]*?)<\/span>/i)?.[1] ?? '',
              );
              if (rank && action) return `${rank} — \`${action}\``;
              return inlineHtmlToMarkdown(itemHtml);
            })
            .filter(Boolean);

          const body =
            matchItems.length > 0
              ? matchItems.join('; ')
              : inlineHtmlToMarkdown(
                  resultHtml.match(/<p\b[^>]*>([\s\S]*?)<\/p>/i)?.[1] ??
                    resultHtml.replace(/^<div\b[^>]*>|<\/div>$/gi, ''),
                );

          if (!body) return '';
          return targetLabel ? `- ${formatBoldKeyValue(targetLabel, body, lang)}` : `- ${body}`;
        })
        .filter(Boolean);

      if (resultLines.length > 0) {
        sections.push([formatBoldHeading(matchesCaption, lang), ...resultLines]);
      }
    }

    return formatBlockquoteSections(sections);
  });
}

interface ParsedImg {
  alt: string;
  src: string;
  isLight: boolean;
  isDark: boolean;
}

function parseImgTag(imgTag: string): ParsedImg {
  const attrs = imgTag.match(new RegExp(`<img\\b(${ATTR_BODY})\\/?>`, 'i'))?.[1] ?? '';
  const cls = getAttr(attrs, 'class') ?? '';
  const src = getAttr(attrs, 'src') ?? '';
  const alt = (getAttr(attrs, 'alt') ?? '').replace(/\s+/g, ' ').trim();
  const isLight =
    /(?:^|[\s_-])light(?:$|[\s_-])/i.test(cls) || /-light(?:\.[a-z0-9]+)?(?:\?|$)/i.test(src);
  const isDark =
    /(?:^|[\s_-])dark(?:$|[\s_-])/i.test(cls) || /-dark(?:\.[a-z0-9]+)?(?:\?|$)/i.test(src);
  return { alt, src, isLight, isDark };
}

function deduplicateParsedImages(images: ParsedImg[]): ParsedImg[] {
  const kept: ParsedImg[] = [];
  for (const img of images) {
    const prev = kept[kept.length - 1];
    if (prev) {
      if (prev.isLight && img.isDark) {
        continue;
      }
      if (prev.isDark && img.isLight) {
        kept[kept.length - 1] = img;
        continue;
      }
      if (prev.alt && img.alt && prev.alt === img.alt) {
        continue;
      }
    }
    kept.push(img);
  }
  return kept;
}

function convertElementLifecycleFigure(figureHtml: string, openAttrs: string, lang: LlmLang): string {
  const title = getAttr(openAttrs, 'aria-label')?.trim() ?? '';
  const intro = inlineHtmlToMarkdown(
    figureHtml.match(
      /<div\b[^>]*class="[^"]*\belement-lifecycle__intro\b[^"]*"[^>]*>([\s\S]*?)<\/div>/i,
    )?.[1] ?? '',
  );
  const caption = inlineHtmlToMarkdown(
    figureHtml.match(/<figcaption\b[^>]*>([\s\S]*?)<\/figcaption>/i)?.[1] ?? '',
  );

  const steps = [...figureHtml.matchAll(/<li\b[^>]*>([\s\S]*?)<\/li>/gi)]
    .map((m, idx) => {
      const liHtml = m[1];
      const num =
        inlineHtmlToMarkdown(
          liHtml.match(
            /<span\b[^>]*class="[^"]*\belement-lifecycle__number\b[^"]*"[^>]*>([\s\S]*?)<\/span>/i,
          )?.[1] ?? '',
        ) || String(idx + 1).padStart(2, '0');
      const name = inlineHtmlToMarkdown(liHtml.match(/<strong\b[^>]*>([\s\S]*?)<\/strong>/i)?.[1] ?? '');
      const desc = inlineHtmlToMarkdown(liHtml.match(/<p\b[^>]*>([\s\S]*?)<\/p>/i)?.[1] ?? '');
      if (name && desc) return `${num}. **${name}** — ${desc}`;
      if (name) return `${num}. **${name}**`;
      const fallback = inlineHtmlToMarkdown(liHtml);
      return fallback ? `${num}. ${fallback}` : '';
    })
    .filter(Boolean);

  const sections: string[][] = [];
  if (title) sections.push([`${diagramPrefix(lang)}${title}`]);
  if (intro) sections.push([intro]);
  if (steps.length > 0) sections.push(steps);
  if (caption) sections.push([caption]);

  return formatBlockquoteSections(sections);
}

function convertFrameTimelineFigure(figureHtml: string, openAttrs: string, lang: LlmLang): string {
  const headerHtml =
    figureHtml.match(
      /<div\b[^>]*class="[^"]*\bframe-timeline__header\b[^"]*"[^>]*>([\s\S]*?)<\/div>/i,
    )?.[1] ?? '';
  const headerTitle = inlineHtmlToMarkdown(
    headerHtml.replace(/<button\b[\s\S]*?<\/button>/gi, '').match(/<strong\b[^>]*>([\s\S]*?)<\/strong>/i)?.[1] ??
      headerHtml.replace(/<button\b[\s\S]*?<\/button>/gi, ''),
  );
  const tracksOpenAttrs =
    figureHtml.match(
      new RegExp(`<div\\b(${ATTR_BODY}class="[^"]*\\bframe-timeline__tracks\\b[^"]*"${ATTR_BODY})>`, 'i'),
    )?.[1] ?? '';
  const tracksAria = getAttr(tracksOpenAttrs, 'aria-label')?.trim() ?? '';
  const figureAria = getAttr(openAttrs, 'aria-label')?.trim() ?? '';
  const title = headerTitle || figureAria || tracksAria;

  const phaseBlocks = extractBalancedDivBlocks(
    figureHtml,
    new RegExp(`<div\\b${ATTR_BODY}class="[^"]*\\bframe-timeline__phase\\b[^"]*"${ATTR_BODY}>`, 'i'),
  );
  const phases = phaseBlocks
    .map((phaseHtml) => {
      const cleaned = phaseHtml.replace(
        /<div\b[^>]*class="[^"]*\bframe-timeline__ticks\b[^"]*"[^>]*>[\s\S]*?<\/div>/gi,
        '',
      );
      const name = inlineHtmlToMarkdown(cleaned.match(/<span\b[^>]*>([\s\S]*?)<\/span>/i)?.[1] ?? '');
      const desc = inlineHtmlToMarkdown(cleaned.match(/<small\b[^>]*>([\s\S]*?)<\/small>/i)?.[1] ?? '');
      if (name && desc) {
        return `- ${formatBoldKeyValue(name, desc, lang)}`;
      }
      const fallback = inlineHtmlToMarkdown(cleaned);
      return fallback ? `- ${fallback}` : '';
    })
    .filter(Boolean);

  const caption = inlineHtmlToMarkdown(
    figureHtml.match(/<figcaption\b[^>]*>([\s\S]*?)<\/figcaption>/i)?.[1] ?? '',
  );

  const sections: string[][] = [];
  if (title) sections.push([`${diagramPrefix(lang)}${title}`]);
  if (phases.length > 0) {
    sections.push(phases);
  } else if (tracksAria && tracksAria !== title) {
    sections.push([tracksAria]);
  }
  if (caption && caption !== title) sections.push([caption]);

  return formatBlockquoteSections(sections);
}

function formatMarkdownImage(img: ParsedImg, lang: LlmLang): string {
  const escapedAlt = img.alt.replace(/\[/g, '\\[').replace(/\]/g, '\\]');
  if (img.src) {
    if (!img.alt) return '';
    return `![${escapedAlt}](${img.src})`;
  }
  return img.alt ? formatDiagramSummary(lang, img.alt, '') : '';
}

function convertGenericFigure(figureHtml: string, openAttrs: string, lang: LlmLang): string {
  const title = getAttr(openAttrs, 'aria-label')?.trim() ?? '';
  const caption = inlineHtmlToMarkdown(
    figureHtml.match(/<figcaption\b[^>]*>([\s\S]*?)<\/figcaption>/i)?.[1] ?? '',
  );

  const inner = figureHtml
    .replace(new RegExp(`^<figure\\b${ATTR_BODY}>`, 'i'), '')
    .replace(/<\/figure>\s*$/i, '')
    .replace(/<figcaption\b[^>]*>[\s\S]*?<\/figcaption>/gi, '')
    .replace(/<button\b[\s\S]*?<\/button>/gi, '');

  const imgTags = [...inner.matchAll(new RegExp(IMG_TAG_PATTERN, 'gi'))].map((m) => parseImgTag(m[0]));
  const keptImgs = deduplicateParsedImages(imgTags)
    .map((img) => formatMarkdownImage(img, lang))
    .filter(Boolean);

  const bodyWithoutImgs = inner.replace(new RegExp(IMG_TAG_PATTERN, 'gi'), '');
  const listItems: string[] = [];
  for (const olMatch of bodyWithoutImgs.matchAll(/<ol\b[^>]*>([\s\S]*?)<\/ol>/gi)) {
    const items = [...olMatch[1].matchAll(/<li\b[^>]*>([\s\S]*?)<\/li>/gi)]
      .map((m, idx) => `${idx + 1}. ${inlineHtmlToMarkdown(m[1])}`)
      .filter((line) => line.replace(/^\d+\.\s*/, '').length > 0);
    listItems.push(...items);
  }
  for (const ulMatch of bodyWithoutImgs.matchAll(/<ul\b[^>]*>([\s\S]*?)<\/ul>/gi)) {
    const items = [...ulMatch[1].matchAll(/<li\b[^>]*>([\s\S]*?)<\/li>/gi)]
      .map((m) => `- ${inlineHtmlToMarkdown(m[1])}`)
      .filter((line) => line.length > 2);
    listItems.push(...items);
  }

  const withoutLists = bodyWithoutImgs
    .replace(/<ol\b[^>]*>[\s\S]*?<\/ol>/gi, '')
    .replace(/<ul\b[^>]*>[\s\S]*?<\/ul>/gi, '');

  const paragraphs = [...withoutLists.matchAll(/<p\b[^>]*>([\s\S]*?)<\/p>/gi)]
    .map((m) => inlineHtmlToMarkdown(m[1]))
    .filter(Boolean);

  const remainingText =
    paragraphs.length === 0 ? inlineHtmlToMarkdown(withoutLists) : '';

  const sections: string[][] = [];
  if (title) sections.push([`${diagramPrefix(lang)}${title}`]);
  if (keptImgs.length > 0) sections.push(keptImgs);
  if (paragraphs.length > 0) sections.push(paragraphs);
  if (remainingText) sections.push([remainingText]);
  if (listItems.length > 0) sections.push(listItems);
  if (caption && caption !== title) {
    if (sections.length === 0) {
      sections.push([`${diagramPrefix(lang)}${caption}`]);
    } else {
      sections.push([caption]);
    }
  }

  return formatBlockquoteSections(sections);
}

function convertFigureToMarkdown(figureHtml: string, lang: LlmLang): string {
  if (/<svg\b/i.test(figureHtml)) {
    const firstSvg = figureHtml.match(/<svg\b[\s\S]*?<\/svg>/i)?.[0] ?? '';
    const svgSummary = extractSvgSummary(firstSvg);
    const captionHtml = figureHtml.match(/<figcaption\b[^>]*>([\s\S]*?)<\/figcaption>/i)?.[1] ?? '';
    const caption = captionHtml ? inlineHtmlToMarkdown(captionHtml) : '';
    return formatDiagramSummary(lang, svgSummary, caption);
  }

  const openAttrs = figureHtml.match(new RegExp(`<figure\\b(${ATTR_BODY})>`, 'i'))?.[1] ?? '';
  if (hasClass(openAttrs, 'element-lifecycle')) {
    return convertElementLifecycleFigure(figureHtml, openAttrs, lang);
  }
  if (hasClass(openAttrs, 'frame-timeline')) {
    return convertFrameTimelineFigure(figureHtml, openAttrs, lang);
  }
  return convertGenericFigure(figureHtml, openAttrs, lang);
}

function replaceFigures(text: string, lang: LlmLang): string {
  return text.replace(/<figure\b[\s\S]*?<\/figure>/gi, (figure) =>
    convertFigureToMarkdown(figure, lang),
  );
}

function replaceStandaloneSvgs(text: string, lang: LlmLang): string {
  return text.replace(/<svg\b[\s\S]*?<\/svg>/gi, (svg) => {
    const svgSummary = extractSvgSummary(svg);
    return svgSummary ? formatDiagramSummary(lang, svgSummary, '') : '';
  });
}

function replaceImages(text: string, lang: LlmLang): string {
  const imgRunRe = new RegExp(`${IMG_TAG_PATTERN}(?:\\s*${IMG_TAG_PATTERN})*`, 'gi');
  const singleImgRe = new RegExp(IMG_TAG_PATTERN, 'gi');

  return text.replace(imgRunRe, (run) => {
    const parsed = [...run.matchAll(singleImgRe)].map((m) => parseImgTag(m[0]));
    const kept = deduplicateParsedImages(parsed);
    return kept
      .map((img) => formatMarkdownImage(img, lang))
      .filter(Boolean)
      .join('\n\n');
  });
}

function replaceComparisonStatuses(text: string): string {
  // Match self-closing tags and paired tags separately so a self-closing tag
  // cannot swallow intermediate prose before a later `</comparison-status>`.
  const statusRe = new RegExp(
    `([ \\t]*)(?:<comparison-status\\b(${ATTR_BODY})\\/>|<comparison-status\\b(${ATTR_BODY})>[\\s\\S]*?<\\/comparison-status>)([ \\t]*)`,
    'gi',
  );
  return text.replace(
    statusRe,
    (_whole, before: string, selfAttrs: string | undefined, pairedAttrs: string | undefined, after: string) => {
      const attrs = selfAttrs ?? pairedAttrs ?? '';
      if (/\bdecorative\b/i.test(attrs)) {
        return before && after ? ' ' : '';
      }
      const value = (getAttr(attrs, 'value') ?? '').trim().toLowerCase();
      const label =
        value === 'yes'
          ? 'Yes'
          : value === 'partial'
            ? 'Partial'
            : value === 'no'
              ? 'No'
              : value
                ? value[0].toUpperCase() + value.slice(1)
                : '';
      return `${before}${label}${after}`;
    },
  );
}

function replaceInlineLinks(text: string): string {
  const linkRe = new RegExp(`<a\\b(${ATTR_BODY})>([\\s\\S]*?)<\\/a>`, 'gi');
  return text.replace(linkRe, (_whole, attrs: string, innerHtml: string) => {
    const href = getAttr(attrs, 'href');
    const label = inlineHtmlToMarkdown(innerHtml);
    if (!href) return label;
    return label ? `[${label}](${href})` : href;
  });
}

function replaceTopLevelDetails(body: string, compactDetails: boolean): string {
  const lines = body.split('\n');
  const out: string[] = [];
  let fenceChar: '`' | '~' | null = null;
  let fenceLen = 0;
  let i = 0;

  while (i < lines.length) {
    const line = lines[i];
    if (fenceChar === null) {
      const open = line.match(/^[ \t]*(`{3,}|~{3,})(.*)$/);
      if (open && !(open[1][0] === '`' && open[2].includes('`'))) {
        fenceChar = open[1][0] as '`' | '~';
        fenceLen = open[1].length;
        out.push(line);
        i += 1;
        continue;
      }
    } else {
      out.push(line);
      const closeRe = new RegExp(`^[ \\t]*${fenceChar === '`' ? '`' : '~'}{${fenceLen},}[ \\t]*$`);
      if (closeRe.test(line)) {
        fenceChar = null;
        fenceLen = 0;
      }
      i += 1;
      continue;
    }

    if (/^[ \t]*<details\b/i.test(line)) {
      const start = i;
      let end = -1;
      let innerFenceChar: '`' | '~' | null = null;
      let innerFenceLen = 0;

      for (let j = i; j < lines.length; j += 1) {
        const cur = lines[j];
        if (innerFenceChar === null) {
          const innerOpen = cur.match(/^[ \t]*(`{3,}|~{3,})(.*)$/);
          if (innerOpen && !(innerOpen[1][0] === '`' && innerOpen[2].includes('`'))) {
            innerFenceChar = innerOpen[1][0] as '`' | '~';
            innerFenceLen = innerOpen[1].length;
            continue;
          }
          if (/<\/details>/i.test(cur)) {
            end = j;
            break;
          }
        } else {
          const innerCloseRe = new RegExp(
            `^[ \\t]*${innerFenceChar === '`' ? '`' : '~'}{${innerFenceLen},}[ \\t]*$`,
          );
          if (innerCloseRe.test(cur)) {
            innerFenceChar = null;
            innerFenceLen = 0;
          }
        }
      }

      if (end !== -1) {
        const block = lines.slice(start, end + 1).join('\n');
        const openAttrs = block.match(new RegExp(`<details\\b(${ATTR_BODY})>`, 'i'))?.[1] ?? '';
        const summaryOverride = compactDetails ? getAttr(openAttrs, 'data-llms-summary') : undefined;
        if (summaryOverride) {
          out.push(summaryOverride.trim());
        } else {
          const inner = block
            .replace(new RegExp(`^\\s*<details\\b${ATTR_BODY}>`, 'i'), '')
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

function transformNonFenceChunk(chunk: string, lang: LlmLang): string {
  return transformOutsideInlineCode(chunk, (masked) => {
    let out = masked.replace(/<!--[\s\S]*?-->/g, '');
    out = replaceKeybindingDemos(out, lang);
    out = replaceFigures(out, lang);
    out = replaceStandaloneSvgs(out, lang);
    out = replaceImages(out, lang);
    out = replaceComparisonStatuses(out);
    out = replaceInlineLinks(out);
    return out;
  });
}

/**
 * Prepares a page's Markdown body for LLM consumers while keeping the single
 * Markdown source intact for HTML:
 * - Always replaces inline `<figure>`/`<svg>`, paired/standalone `<img>`,
 *   `<div class="doc-tabs">`, `<div class="keybinding-demo">`,
 *   `<comparison-status>`, inline `<a>`, and HTML comment markers outside
 *   fenced code blocks and inline code spans with clean, lossless Markdown.
 * - Handles `<details>` by consumer:
 *   - `compactDetails: true` (`/llms-full.txt`): replaces `<details data-llms-summary="...">`
 *     with its 1-line summary + source link, and unwraps other `<details>`.
 *   - `compactDetails: false` (single-page `*.md`): unwraps every `<details>`
 *     so an agent fetching one page directly receives complete, self-contained
 *     examples without an extra network hop.
 */
export function formatMarkdownForLlm(
  body: string,
  lang: LlmLang = 'en',
  options: { compactDetails?: boolean } = {},
): string {
  const afterDetails = replaceTopLevelDetails(body, options.compactDetails ?? false);

  // Pass 1: expand `<div class="doc-tabs">` outside existing fenced code blocks.
  // Re-split fences afterward so fenced code blocks produced from `<pre><code>`
  // inside doc-tabs (such as SVG snippets) are protected during Pass 2.
  const afterDocTabs = splitFencedCodeBlocks(afterDetails)
    .map((segment) =>
      segment.isCodeFence
        ? segment.text
        : transformOutsideInlineCode(segment.text, (masked) => replaceDocTabs(masked, lang)),
    )
    .join('\n');

  const transformed = splitFencedCodeBlocks(afterDocTabs, { closeUnclosed: true })
    .map((segment) =>
      segment.isCodeFence
        ? segment.text
        : transformNonFenceChunk(segment.text, lang).replace(/\n{3,}/g, '\n\n'),
    )
    .join('\n');

  return transformed.trim();
}
