---
title: TextView
description: 渲染 Markdown 与 HTML 文本，并支持自定义 Markdown 插件。
---

# TextView

`TextView` 用于在 GPUI 中渲染格式化文本。它支持 Markdown、简单 HTML、文本选择、代码块操作，以及通过 Markdown 插件解析和渲染项目自定义语法。

标准实现现在位于 `gpui-base`；本模块保留兼容重导出和组件主题适配。仅使用 Base 时的设置、完整默认样式及可选语法高亮请参阅 [GPUI Base TextView](../base/text-view.md)。

`TextView::selectable(true)` 使用 `gpui-base` 提供的窗口级文本选择引擎。如果要让普通文本或自定义 renderer 参与同一选择，请参阅 [GPUI Base Text Selection](../base/text-selection.md)。

## 导入

```rust
use gpui_kit::component::text::{markdown, TextView};
```

## 用法

### Markdown

只需要渲染 Markdown 时，可以使用 `markdown` helper：

```rust
use gpui_kit::component::text::markdown;

markdown("# Hello\n\nThis is **Markdown**.")
    .selectable(true)
    .scrollable(true)
```

如果需要稳定 id，也可以直接构造 `TextView`：

```rust
use gpui_kit::component::text::TextView;

TextView::markdown("preview", markdown_source)
    .selectable(true)
```

### HTML

```rust
TextView::html("html-preview", "<strong>Hello</strong>")
```

### 放在有底色的容器里

没有显式设置 `.style()` 的 `TextView` 会跟随容器的文字颜色。如果底色与页面明暗相反，例如 `Filled` 样式的 [Bubble](bubble.md)，链接、次要文字、代码和表格背景、边框、选择色也会从这个颜色推算，并且不使用语法高亮，所以内容不需要额外设置样式：

```rust
Bubble::new().child(TextView::markdown("reply", text))
```

### 流式文字淡入

聊天回复是分块到达的。`stream_fade(true)` 会让每一块新文字在落点处淡入，而不是直接蹦出来，观感与 Claude 展示回复的方式一致：

```rust
TextView::new(&self.reply).stream_fade(true)
```

淡入以渲染后的文字为准：`push_str`，或者 `set_text` 传入以当前文本为前缀的更长文本，新增的部分从透明渐变到正常颜色，用时 350ms、ease-out 曲线，这是从 Claude 实测得到的节奏：比模型每块 50–300ms 的到达间隔更长，于是相邻几块的淡入互相重叠，尾部呈现为一段渐变，而不是最新一块突然变实。代码块里的代码和表格单元格里的文字同样参与。流式过程中被补齐的 Markdown 标记（`**bo` 变成粗体 `bold`）只让发生变化的字形重新淡入，不会整段闪烁。替换当前内容的文本直接显示；系统开启减少动态效果时也直接显示。不开启就没有任何动画。

需要自定义时长、缓动，或者让每块按词逐个浮现时，通过 `.motion(...)` 传入 `TextViewMotion`，详见 [GPUI Base TextView](../base/text-view.md#保留状态与动态更新)。

### 高亮文本范围

应用在文档里搜索，或者指向文档里的某处引用时，用 `set_range_highlights` 把这些范围标出来。搜索由应用负责：在视图显示的文本 `rendered_text()` 里找到范围，连同绘制用的颜色一起交回，当前结果用更醒目的颜色：

```rust
use gpui_kit::component::{
    ActiveTheme as _,
    text::{RangeHighlight, RangeHighlightError, TextViewState},
};

fn highlight_matches(
    state: &mut TextViewState,
    query: &str,
    current_match: usize,
    cx: &mut Context<TextViewState>,
) -> Result<(), RangeHighlightError> {
    let (color, current_color) = (cx.theme().warning.opacity(0.3), cx.theme().warning);
    let text = state.rendered_text();
    let matches = if query.is_empty() {
        Vec::new()
    } else {
        text.as_str().match_indices(query).collect()
    };
    let highlights = matches.into_iter().enumerate().map(|(ix, (start, found))| {
        RangeHighlight::new(
            start..start + found.len(),
            if ix == current_match { current_color } else { color },
        )
    });
    state.set_range_highlights(highlights, cx)
}
```

`rendered_text()` 与纯文本复制得到的文字一致：`hello **world**` 读作 `hello world`，转义字符已经还原，标题和列表的标记不在其中。偏移量是 UTF-8 字节偏移，`str` 搜索返回的范围可以直接传入；重复出现的词组按各自的位置区分。文本在第一次读取时才会生成。

高亮绘制在文字背后、选区之下，换行、对齐、语法颜色、链接、选择和复制都保持不变。多个高亮重叠时，后面的覆盖前面的。跨越两个块的范围在两个块里分别绘制。不属于任何块的文字不会绘制：块之间的换行、表格单元格之间的空格、自定义块、HTML 块和 inline plugin 对象。只有起点在终点之后、超出范围或不在字符边界上的范围会被拒绝，同一批的整组高亮也一并拒绝。

内容变化时，高亮会跟随它所在的块，保留到这个块里文字开始变化的位置为止。流式追加的文字（无论通过 `push_str` 还是 `set_text`）不影响前面的高亮；修改某处时，修改前后的高亮都会保留。表格单元格只按位置区分，因此修改表格内部时，被修改的那一行及其后各行单元格的高亮都会失效。视图会发出通知：观察这个 state，重新在新的 `rendered_text()` 里搜索即可。请在同一次 state 更新中计算范围并调用 `set_range_highlights`，确保范围对应当前文本。属于文字本身的背景（例如 `<mark>` 和语法高亮）会覆盖在范围高亮之上（行内代码的背景在高亮之下），高亮也不会随流式文字一起淡入。HTML 视图不支持范围高亮。

如果应用保存的是 Markdown 源码里的范围，例如用户评论某段文字时 `selected_source_range()` 返回的范围，就在同一个 `rendered_text()` 上用 `range_for_source` 逐个转换：

```rust
use std::ops::Range;

use gpui_kit::component::{
    ActiveTheme as _,
    text::{RangeHighlight, RangeHighlightError, TextViewState},
};

fn highlight_comments(
    state: &mut TextViewState,
    markdown: &str,
    comments: &[Range<usize>],
    cx: &mut Context<TextViewState>,
) -> Result<(), RangeHighlightError> {
    let text = state.rendered_text();
    // 范围对应的是 `markdown`。它解析完成之前，视图显示的仍是之前的源码；
    // 等视图发出通知后再转换一次。
    if text.source() != markdown {
        return Ok(());
    }
    let color = cx.theme().info.opacity(0.3);
    let highlights = comments
        .iter()
        .filter_map(|comment| text.range_for_source(comment.clone()))
        .map(|range| RangeHighlight::new(range, color));
    state.set_range_highlights(highlights, cx)
}
```

`range_for_source` 返回能包含该源码范围所渲染出的全部字符的最小范围。不渲染任何文字的源码（强调符号、标题和列表标记、代码围栏、表格竖线、链接地址）不影响结果，因此 `**bold**` 和 `bold` 转换出的范围相同。只要字符的源码有一部分落在范围内，这个字符就会被包含：`&amp;` 的一部分对应 `&`，inline plugin 对象源码的一部分对应该对象的全部文字。把选区报告的源码范围转换回来，得到的就是原来选中的范围；只是块之间的换行不对应任何源码，落在选区两端时不会包含在内：全选转换回来的范围不含最后一个块之后的换行。

`rendered_text().source()` 是最近一次完成解析的源码。用 `push_str` 追加文字时，它是交给视图的文本的前缀；用 `set_text` 替换内容后，在新文本解析完成之前，它可能仍是之前那段不相干的文本。因此转换前要像示例那样，先确认它就是范围所对应的源码。范围为空、超出范围或不在字符边界上，或者没有渲染出任何文字时返回 `None`；HTML 视图总是返回 `None`。

### 滚动到范围

`reveal_range` 滚动到同一份文本里的某个范围，比如用户跳到下一个结果时的当前结果：

```rust
state.reveal_range(current_range, cx)?;
```

它把范围起点所在的那一行滚动到可见区域内，长段落中间的某一行也能定位到；这一行（或整块显示的块）已经可见时，视图保持不动。空范围会显示它所在位置的那一行。`scrollable` 视图自己滚动。按内容高度排版的视图会让最近的外层 `gpui::list` 滚动，聊天记录就是这种情况，前提是承载视图的那一行已经完成布局，这一行可能不在屏幕上时，先滚动到这一行。其他滚动容器（例如设置了 `overflow_y_scroll` 的 `div`）通过 `on_reveal` 滚动，回调会收到这一行在窗口坐标中的位置：

```rust
let scroll = scroll_handle.clone();
TextView::new(&state).on_reveal(move |line, _, _| {
    let viewport = scroll.bounds();
    let mut offset = scroll.offset();
    if line.bottom() > viewport.bottom() {
        offset.y -= line.bottom() - viewport.bottom();
    } else if line.top() < viewport.top() {
        offset.y += viewport.top() - line.top();
    }
    scroll.set_offset(offset);
})
```

不覆盖任何块文字的范围（例如自定义块里的文字）会把整个块滚动到可滚动视图的可见区域内。只执行最后一次请求。它像高亮一样跟随内容变化；如果它所在的文字发生变化、视图用 `max_lines` 限制了行数，或者一秒内无法显示，请求就会被取消，因此不会在很久之后才突然滚动。表格里横向滚出的文字不会被滚动出来；整块显示且比视图更高的块从下方滚入时，显示的是它的末尾；放在应用列表里的可滚动视图只滚动自身；共用同一个 state 的多个视图共用同一个请求。

滚动请求只是尽力而为：返回 `Ok(())` 表示范围对当前文本有效、请求已被接受，并不表示视图已经滚动；请求被取消时也不会另行通知。

### 坐标与源码位置

应用自己绘制选区，或者为指针下的词显示卡片时，可以用 `source_offset_for_point` 把窗口坐标换算成 Markdown 源码里的位置，再用 `bounds_for_source_offset` 找到某个源码位置显示在哪里。以源码偏移保存的选区不依赖视图本身：聊天记录可以让选区跨越多条消息，即使这些消息所在的行已经滚出虚拟列表，之后再用 `range_for_source` 和 `set_range_highlights` 画回来。两个方法读取的都是视图上一次绘制时文字的位置，视图设为 `hit_testable` 后才会保留这些信息：

```rust
use gpui_kit::component::text::{TextView, TextViewState};

// 选区由应用绘制，所以关闭视图自带的选择。
let state = cx.new(|cx| TextViewState::markdown(source, cx).hit_testable(true));
TextView::new(&state).selectable(false);

/// 在 `position` 按下时落在源码的哪个位置，以及要绘制的光标。
fn caret_at(
    state: &TextViewState,
    position: Point<Pixels>,
) -> Option<(usize, Bounds<Pixels>)> {
    let hit = state.source_offset_for_point(position)?;
    let caret = state.bounds_for_source_offset(hit.offset(), hit.affinity())?;
    Some((hit.offset(), caret))
}
```

命中结果是离该点最近的光标位置：点在行尾之后时，结果是这一行的末尾；点在两个块之间时，结果落在较近的块里。结果还带有一个 `CaretAffinity`，因为同一个偏移可能对应两个位置。在软换行处，它既是上一行的末尾（`Upstream`），也是下一行的开头（`Downstream`）；在不渲染任何内容的源码里，例如强调符号、链接地址或块之间的空行，它既在前面文字之后，也在后面文字之前。把命中结果的 affinity 传回 `bounds_for_source_offset`，光标就会画在命中的那一侧。

图片、数学公式这类行内插件对象，以及图表这类自定义块，内部没有光标位置。点在这类对象上时，`atom()` 返回绘制它的源码范围，选区可以把它作为一个整体选中，偏移则取离该点较近的那一侧边缘。这类对象边缘的光标与对象一样高。

查询时不会重新排版，所以结果来自上一次绘制，坐标也是那次绘制的窗口坐标。在视图以 `hit_testable` 绘制之前、视图没有绘制时（例如离开窗口，或所在的虚拟列表行已经滚走），以及新内容还没有绘制出来时，两个方法都返回 `None`。点在视图显示区域之外、或者视图是 HTML 时，同样返回 `None`。偏移对应的是 `rendered_text().source()`，因此像使用 `range_for_source` 一样，先确认它与你的偏移所依据的源码一致。不是 `hit_testable` 的视图不会为此保留任何信息。

## 触摸选择

在触摸屏上，长按会选中手指下的单词，手指按住不放时选区跟随手指移动。抬起手指后，选区上方会出现包含 `复制` 和 `全选` 的编辑菜单，并在选区两端各显示一个拖动 handle。拖动 handle 会移动对应的一端，另一端保持不动；`全选` 选中被按下的那个视图，其 handle 仍可继续调整结果。

handle 和菜单由 [`Root`](./root.md) 为整个窗口选区绘制，因此跨多个视图的选区也能覆盖到。点击其他位置会清除它们；手指滚动内容时菜单会暂时让开。

## 任务列表

Markdown 任务列表项（`- [ ]`、`- [x]`）会显示一个复选框，默认不可交互。使用
`on_task_toggle` 让用户勾选或取消勾选，回调收到一个 `TaskToggleEvent`：

- `checked()` 是该项现在应有的勾选状态。
- `item_range()` 是被点击的列表项在源文本中的字节范围，包括嵌套的子列表。
- `marker_range()` 是它的 `[ ]` 或 `[x]` 标记的字节范围。

```rust
use gpui_kit::component::text::markdown;

let view = cx.entity().downgrade();
markdown(self.source.clone()).on_task_toggle(move |event, _window, cx| {
    _ = view.update(cx, |this, cx| {
        let marker = if event.checked() { "[x]" } else { "[ ]" };
        this.source.replace_range(event.marker_range(), marker);
        cx.notify();
    });
})
```

`TextView` 不会修改自己的文本：源文本归应用所有，由应用替换标记并渲染新的文本。

## 图片

Markdown 的 `![alt](src)` 和 HTML 的 `<img src>` 都通过 GPUI 的 `img` 元素渲染，
`src` 决定字节从哪里来：

- `http://`、`https://` URL 使用应用的 HTTP client 拉取。
- `data:` URL 就地解码，文档可以内嵌自己的图片（`data:image/png;base64,…`，
  或者百分号编码的 `data:image/svg+xml,…`）。GPUI 能解码的图片格式都可以；
  media type 不是图片的 `data:` URL 会交给默认加载器，像其他加载失败的图片一样报错。
- 其余的值——相对路径、`file://`、自定义 scheme——原样作为 URI 传下去。
  `TextView` 不会替文档读文件系统或 asset bundle。

设置 `image_source` 后，默认策略 `ImageSourcePolicy::ResolverOnly` 会把所有图片交给回调。
选择 `ImageSourcePolicy::PreferDataUrl` 时，`TextView` 优先提取内嵌图片，其余来源仍由回调处理。
没有设置回调时，两种策略都沿用默认加载方式。

下面的例子由应用拒绝内嵌图片以外的所有来源。

```rust
use gpui_kit::{ImageCacheError, ImageSource, component::text::{ImageSourcePolicy, markdown}};
use std::sync::Arc;

markdown(source)
    .image_source_policy(ImageSourcePolicy::PreferDataUrl)
    .image_source(|_| ImageSource::Custom(Arc::new(|_, _| {
        Some(Err(ImageCacheError::Asset("Image blocked".into())))
    })))
```

媒体类型不受支持或数据无法提取时，`data:` URL 仍交给回调处理。
选定的来源还在加载或加载失败时，视图不会重试原地址。
如果应用需要逐张检查图片，包括内嵌 SVG，请使用 `ResolverOnly`。

要为整个子树设置加载策略，把 `TextView` 包在一个安装了 GPUI
`ImageCache` 的元素里。它内部的每个 `img`（包括文档生成的）都会先向这个 cache
请求自己的 `Resource`，再回退到默认加载器：

```rust
use gpui_kit::{ImageCache, ImageCacheProvider};

div()
    .image_cache(app_image_cache.clone())
    .child(markdown("![diagram](app://diagrams/pipeline.svg)"))
```

`ImageCache::load` 拿到 `Resource::Uri` 后自行决定怎样得到 `RenderImage`，
加载策略归应用所有，文档本身仍是普通 Markdown。

## Markdown 插件

使用 `.plugin(...)` 支持自定义 Markdown 格式。插件同时拥有解析和渲染逻辑，调用方只需要把它挂到 `TextView` 上：

```rust
markdown(source)
    .plugin(TickerPlugin::new())
```

Markdown 插件实现 `MarkdownPlugin`：

```rust
use gpui_kit::{App, IntoElement, ParentElement as _, Window};
use gpui_kit::component::text::{
    markdown_ast, MarkdownNode, MarkdownParseContext, MarkdownPlugin,
};

struct TickerNode {
    symbol: String,
}

struct TickerPlugin;

impl TickerPlugin {
    fn new() -> Self {
        Self
    }
}

impl MarkdownPlugin for TickerPlugin {
    fn is_block(&self) -> bool {
        true
    }

    fn name(&self) -> &str {
        "ticker"
    }

    fn parse(
        &self,
        node: &markdown_ast::Node,
        cx: &MarkdownParseContext<'_>,
    ) -> Option<MarkdownNode> {
        let markdown_ast::Node::Paragraph(paragraph) = node else {
            return None;
        };
        let [markdown_ast::Node::Text(text)] = paragraph.children.as_slice() else {
            return None;
        };
        let symbol = text.value.strip_prefix('$')?;

        Some(
            MarkdownNode::new(
                "ticker",
                TickerNode {
                    symbol: symbol.to_string(),
                },
            )
            .text(format!("${symbol}"))
            .markdown(cx.node_source(node).unwrap_or(text.value.as_str())),
        )
    }

    fn render(
        &self,
        node: &MarkdownNode,
        _window: &mut Window,
        _cx: &mut App,
    ) -> impl IntoElement {
        let ticker = node.data::<TickerNode>().expect("ticker node data");

        gpui_kit::div().child(format!("${}", ticker.symbol))
    }
}
```

然后挂到 Markdown `TextView`：

```rust
markdown("$AAPL.US")
    .plugin(TickerPlugin::new())
```

## MarkdownNode

`MarkdownNode` 是 `parse` 和 `render` 之间传递的中性数据结构。

```rust
MarkdownNode::new("ticker", TickerNode { symbol })
    .text("$AAPL.US")
    .markdown("$AAPL.US")
```

- `name` 是稳定的节点名称，用于匹配 renderer。
- `data` 是 parser 产生的类型化数据，通过 `node.data::<T>()` 读取。
- `text` 是纯文本表示，用于选择和未注册 renderer 时的回退渲染。
- `markdown` 是 Markdown 表示，用于将文档重新序列化为 Markdown。

## Block plugin

Block plugin 在 `is_block()` 中返回 `true`，使用 block parser 和 renderer：

```rust
fn is_block(&self) -> bool {
    true
}
```

Inline plugin 保留默认的 `is_block() == false`，`render_inline` 返回 `Option<InlineElement>`。通过 `InlineElement::new(...)` 包裹任意 GPUI 元素，使用原生样式与事件，并按需指定基线。TextView 将整个元素作为原子对象测量和选择，支持纯文本与 Markdown 复制、文本降级和异步布局失效。契约与 `.plugin(...)` 注册示例详见[Inline plugin](../base/text-view.md#inline-plugin)。Component 层导出相同的 `InlineElement` 和 `InlineRenderContext` 类型。

## YAML Frontmatter

YAML frontmatter 不属于 CommonMark 或 GFM，因此默认不启用。启用 parser
construct 并挂载 `FrontmatterPlugin` 后，顶层 mapping 会渲染为
`DescriptionList`：

```rust
use gpui_component::text::{markdown, FrontmatterPlugin, MarkdownExtensions};

let extensions = MarkdownExtensions::default().frontmatter();

markdown("---\nname: example\ndescription: Example metadata.\n---")
    .markdown_extensions(extensions)
    .plugin(FrontmatterPlugin::new())
```

值以纯文本渲染。支持简单的无引号值，以及使用 `|-` 或 `>-` 的 block scalar；
literal scalar 会保留内容缩进。带引号的值、行尾注释、集合、别名、其他 block
header，以及包含额外缩进行的 folded scalar 会回退为 YAML code block，
保留原始内容，避免显示错误解析的值。

## 代码块操作

可以为 Markdown 代码块渲染操作控件：

```rust
markdown(source)
    .code_block_actions(|code_block, _window, _cx| {
        gpui_kit::div().child(format!("Run {}", code_block.lang().unwrap_or_default()))
    })
```

## 行内代码样式

通过 `TextView::inline_code_style(StyleRefinement)` 覆盖行内代码样式。覆盖在主题、显式样式和表面颜色适配之后应用；未指定的属性保留默认值，指定的颜色在反色表面上也保持不变。

现有 `TextViewStyle::inline_code(HighlightStyle)` 保持兼容；视图上的覆盖样式具有更高优先级，公开的 `TextViewStyle` 结构字段不变。

```rust
use gpui_kit::{StyleRefinement, Styled as _, rems};
use gpui_kit::component::ActiveTheme as _;

TextView::markdown("notes", "Run `cargo build` first.")
    .inline_code_style(
        StyleRefinement::default()
            .text_size(rems(1.))
            .px(rems(0.25))
            .border_1()
            .border_color(cx.theme().border),
    )
```

支持字体、字号、字体特性、后备字体、字重、斜体、文字颜色、下划线、删除线、背景、边框宽度／颜色／线型、圆角和内边距。字号使用像素或相对于窗口的 rem；非有限值和非正值会被忽略。默认字号仍为周围文字的 0.875 倍，默认不绘制边框。内边距和边框宽度参与换行与表格列宽计算。外边距、定位、flex、显式容器尺寸、overflow 和交互属性不参与渲染；行高由段落控制。

## 列表与引用块样式

通过 `TextView::list_style(StyleRefinement)` 和 `blockquote_style(StyleRefinement)` 覆盖列表标记和引用块样式。覆盖在主题、显式样式和表面颜色适配之后应用；未指定的属性保留默认值，指定的颜色在反色表面上也保持不变。公开的 `TextViewStyle` 结构字段不变。

```rust
use gpui_kit::{StyleRefinement, Styled as _};
use gpui_kit::component::ActiveTheme as _;

TextView::markdown("notes", "1. First\n2. Second\n\n> Quoted")
    .list_style(StyleRefinement::default().text_color(cx.theme().primary))
    .blockquote_style(StyleRefinement::default().border_color(cx.theme().primary))
```

列表标记样式作用于每个列表项的项目符号或序号列，叠加在默认样式之上：次要文字颜色、以列表缩进为最小宽度、文字右对齐、右内边距为缩进的 0.3 倍。颜色、字体、字号、字重等文字属性用于标记本身；宽度、内边距等盒模型属性会改变标记列。其文字颜色也用于未勾选任务复选框的边框；已勾选的复选框仍使用链接颜色。

引用块样式作用于引用容器，叠加在默认样式之上：次要文字颜色、边框颜色的 2px 左边框、左内边距为正文字号的 0.9 倍。边框宽度和颜色用于引用竖线；文字属性、背景、内边距和圆角作用于引用及其内部内容。子块显式设置的样式仍优先，例如标题和表格的字号。其他元素属性与普通 `div` 一样作用于容器。代码块、表格、分隔线和已完成任务仍使用共享的次要文字颜色和边框颜色。
