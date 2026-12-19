export interface DocsGroupDefinition {
  id: string;
  label: {
    en: string;
    'zh-CN': string;
  };
  /** Slugs under `website/docs/` (without `.md`), in recommended reading order. */
  slugs: readonly string[];
}

/**
 * Shared learning-path and Diátaxis grouping for `website/docs/` and
 * `website/zh-CN/docs/`.
 *
 * Used by both `sidebar.ts` (human navigation) and `llms.ts` (`/llms.txt` for
 * AI agents) so both audiences see the same structure without changing page
 * URLs or breaking historical version builds.
 */
export const DOCS_GROUPS: readonly DocsGroupDefinition[] = [
  {
    id: 'get-started',
    label: { en: 'Get Started', 'zh-CN': '快速开始' },
    slugs: ['index', 'installation', 'getting-started'],
  },
  {
    id: 'core-concepts',
    label: { en: 'Core Concepts', 'zh-CN': '核心概念' },
    slugs: [
      'entity',
      'context',
      'render',
      'render-once',
      'window',
      'multi-window',
      'global',
      'shared-string',
    ],
  },
  {
    id: 'interaction-async',
    label: { en: 'Interaction & Async', 'zh-CN': '交互与异步' },
    slugs: ['focus', 'action', 'keybinding', 'event', 'task'],
  },
  {
    id: 'layout-drawing',
    label: { en: 'Layout, Styling & Drawing', 'zh-CN': '布局、样式与绘制' },
    slugs: [
      'style',
      'element',
      'element_id',
      'paint',
      'geometry',
      'text-system',
      'animation',
      'view-cache',
    ],
  },
  {
    id: 'app-capabilities',
    label: { en: 'App Capabilities', 'zh-CN': '应用能力' },
    slugs: [
      'assets',
      'fonts',
      'image',
      'i18n',
      'system-notification',
      'webview',
      'native-extension',
    ],
  },
  {
    id: 'testing-shipping',
    label: { en: 'Testing & Shipping', 'zh-CN': '测试与发布' },
    slugs: [
      'accessibility',
      'test',
      'driver',
      'fps',
      'packaging',
      'auto-update',
      'webassembly',
      'mobile',
    ],
  },
  {
    id: 'guides-reference',
    label: { en: 'Guides & Reference', 'zh-CN': '指南与参考' },
    slugs: ['design-guides', 'coding-guides', 'comparison', 'faq'],
  },
];

export const DOCS_FALLBACK_GROUP_LABEL = {
  en: 'More',
  'zh-CN': '更多',
} as const;
