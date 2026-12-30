---
title: Editor
description: 支持语法高亮、行号、折叠和文本装饰的源代码编辑器。
---

# Editor

`Editor` 用于编辑源代码。单行输入请使用 [Input](./input.md)，普通多行文本请使用 [Textarea](./textarea.md)。

## 导入

```rust
use gpui_kit::component::input::{Editor, EditorState, TabSize};
```

## 语言编辑规则

`LanguageConfig` 描述语言规则；`.auto_close(bool)` 和 `.smart_indent(bool)` 是独立的编辑器选项。
切换语言或替换规则不会重置这两个选项。自动补全、跳过结束符和成对 Backspace 使用
`auto_closing_pairs`；Enter 使用 `brackets` 和 `indentation_rules`，因此关闭自动补全后，
仍可在已有括号内换行并缩进。

```rust
use gpui_kit::component::input::{
    AutoClosingPair, BracketPair, language_config::LanguageConfig, SyntaxContext, set_language_config,
};

let rules = LanguageConfig::default()
    .brackets([BracketPair::new("{", "}"), BracketPair::new("(", ")")])
    .auto_closing_pairs([
        AutoClosingPair::new("{", "}")
            .not_in([SyntaxContext::String, SyntaxContext::Comment]),
        AutoClosingPair::new("(", ")")
            .not_in([SyntaxContext::String, SyntaxContext::Comment]),
    ]);

set_language_config("rust", rules, cx);

let editor = cx.new(|cx| {
    EditorState::new(window, cx)
        .language("rust")
        .auto_close(true)
        .smart_indent(true)
});
```

`set_language_config` 替换当前应用中指定语言的配置，已有编辑器在下一次编辑时立即使用它，
即使配置修改和编辑发生在同一个事件处理函数内。语言别名共享配置，例如 `python`、`py`、
`pyi`，不受对应 grammar feature 是否启用影响。自定义配置在 Component 初始化后仍然保留。
精确注册的自定义 grammar 名称优先于内置别名，并保留原始大小写。
未知语言使用 `LanguageConfig::default()`。

Component 安装 `LanguageProvider`，统一提供语言名称、默认规则及每个编辑器的语法提供者。
首次编辑和切换语言后的语法选择都不依赖 render。直接使用 Base 时，可通过
`set_language_provider` 安装自己的语言服务；普通 Component 使用者只需调用
`set_language_config`。高亮的 grammar 资源可使用 `highlighter::GrammarConfig`，
原有 `highlighter::LanguageConfig` 名称保持兼容。

配对使用字符串，支持多字符定界符。`auto_closing_pairs = None` 表示使用 `brackets`；
`Some(vec![])` 表示禁用全部自动配对，其 builder 设置的是 `Some`。
`auto_close_before` 指定允许自动补全的后方字符；空白和文档末尾始终允许。
`not_in` 依赖语法上下文提供者；没有提供者时 Base 按 `Code` 处理。
启用对应 Tree-sitter grammar 后，Component 会安装语法上下文提供者。

`IndentationRules::new(increase, decrease)` 接受两个已编译的 `regex::Regex`。
Enter 时分别匹配光标前、后的文本；未配置增加缩进模式时，使用结构括号判断。
这些规则不会重新格式化已有行或粘贴内容。Python 的默认规则额外识别末尾冒号，
未知语言仅使用结构括号。

编辑器或其右键菜单在活动窗口中获得焦点时，文本和光标静止 50 毫秒后，会为每个光标处的
括号及其配对括号绘制边框；在此之前，边框随文本移动。光标位于两个括号之间时，取光标后的括号；它没有配对括号时，取光标前的括号。
两个光标把同一段字符视为不同配对的一部分时，只为位置靠前的光标所匹配的那一对绘制边框。
有选区的光标处、编辑器被禁用或括号没有配对时，不绘制边框。

配对取自语言的 `brackets`，只有代码中的定界符才计入。是否为代码由
`InputHighlighter::syntax_contexts` 判断，Component 根据语法高亮的语法树回答；
高亮器不提供时，由语法上下文提供者判断。两者都没有时，字符串和注释中的定界符也会计入。
`begin` 这类单词只按完整单词匹配，不区分 ASCII 大小写。不同配对可以共用结束符，例如 `if`/`end` 和
`do`/`end`。开始符与结束符相同的配对不绘制边框；既结束一个配对又开始另一个配对的定界符
视为开始符。两个括号之间不足 100,000 字节时才会配对，多个光标平分这一上限。
查找超过 4 毫秒时，不绘制任何边框。

默认绘制边框。`.match_brackets(false)` 将其关闭，`set_match_brackets` 可在运行时切换；
两者都不影响 `brackets` 和自动补全。

`.bracket_pair_colors(true)` 可按嵌套层级为配对括号着色，循环使用当前主题的调色板，并为未配对的括号应用错误色；`set_bracket_pair_colors` 可在运行时切换。该选项默认关闭，沿用与 `match_brackets` 相同的语言 `brackets` 与代码上下文规则，并在输入路径之外增量更新（超过 2 MiB 的文档和超过 10,000 字节的单行将跳过着色）。

这是 Monaco 风格语言配置的已支持子集，不直接加载 Monaco JSON 或 `.scm`。
包围选区、自定义 `onEnterRules` 留待后续实现。

### 注释

`ToggleComments` 把选区覆盖的行变成注释；如果这些行已经全是注释，则恢复原样。同一个选区里的注释符号对齐到最小的缩进，空行保持不变。每个选区各自切换，撤销一次即可全部还原。

编辑器自带内置语言的注释语法。CSS、HTML 这类只有块注释的语言，会用一个块注释包住这些行。

这个 action **没有默认快捷键**。可以只为编辑器绑定，也可以从菜单派发给当前聚焦的编辑器：

```rust
use gpui_kit::component::input::ToggleComments;

const EDITOR: Option<&str> = Some("Input && mode == editor");

cx.bind_keys([
    #[cfg(target_os = "macos")]
    KeyBinding::new("cmd-/", ToggleComments, EDITOR),
    #[cfg(not(target_os = "macos"))]
    KeyBinding::new("ctrl-/", ToggleComments, EDITOR),
]);
```

只读的编辑器和没有注释语法的语言不处理这个 action，交给外层的视图。嵌在其他语言里的代码（例如 HTML 里的脚本）使用外层语言的注释语法。

## 基础用法

```rust
let editor = cx.new(|cx| {
    EditorState::new(window, cx)
        .language("rust")
        .line_number(true)
        .folding(true)
        .tab_size(TabSize {
            tab_size: 4,
            hard_tabs: false,
        })
        .default_value("fn main() {\n    println!(\"Hello\");\n}")
});

Editor::new(&editor).h(px(320.))
```

使用 `.language()` 指定语法高亮语言。应用需要启用对应的 Cargo feature，例如 `tree-sitter-rust` 或 `tree-sitter-markdown`；也可以使用 `tree-sitter-languages` 包含全部内置语法。

高亮引擎有两种，通过 `gpui-kit` 的 Cargo feature 选择，默认都不启用：

- `tree-sitter`：解析出语法树，折叠和需要语法信息的编辑行为也依赖它。每种语言对应上面提到的一个 grammar feature，全部启用会让应用增加几十 MB。
- `syntect`：用正则表达式为约 200 种语言提供高亮，只增加几 MB。它不生成语法树，所以折叠按花括号匹配，编辑时也没有语法上下文。适合只需要显示高亮代码、不需要结构化编辑器的应用：

```toml
gpui-kit = { version = "{{gpui_kit_version}}", features = ["syntect"] }
```

两者同时启用时使用 `tree-sitter`。

两者都可以构建到 WebAssembly。在该目标上，`tree-sitter` 的 grammar 需要支持 wasm32 的 C 工具链，并且其中八种暂时无法使用，详见 [WebAssembly](../docs/webassembly.md#语法高亮)。

## 编辑器选项

```rust
let editor = cx.new(|cx| {
    EditorState::new(window, cx)
        .language("json")
        .line_number(true)
        .folding(true)
        .show_whitespaces(true)
        .scroll_bounce(true)
        .active_line_only_when_focused(true)
        .default_value(source)
});
```

`scroll_bounce(true)` 让超出编辑器高度的代码在触控板或 Magic Mouse 的精细像素滚动到达顶部或底部时越过边缘并弹回，与 [Textarea](./textarea.md#滚动回弹) 相同。行号栏随代码移动，外框和滚动条保持不动；普通鼠标滚轮的按行滚动不触发回弹。

`active_line_only_when_focused(true)` 让当前行的行号、当前行背景和光标所在行的折叠按钮只在编辑器或其右键菜单获得焦点时显示，这样界面上有多个编辑器时，只有获得焦点的那个显示当前行。

滚动条默认位于右侧和底部。使用 `scrollbar_placement` 可调整其位置；放在左侧的纵向滚动条位于编辑器左边缘，覆盖在行号之上；若 gutter 位于右侧，文本会与滚动条保持间距。与覆盖最后一行的底部滚动条一样，顶部滚动条覆盖在第一行之上，不为自身预留空间。运行时可用 `set_scrollbar_placement` 替换位置。

在右侧 gutter、左侧滚动条的镜像窗格中，横向轨道会避开 gutter，纵向轨道仍位于窗格外侧边缘。

```rust
EditorState::new(window, cx).scrollbar_placement(ScrollbarPlacement::BottomLeft)
```

行号和折叠图标所在的 gutter 默认位于左侧。在并排 diff 中，两侧的 gutter 可以朝向中间，使对应行的行号隔着分隔线相邻。左侧窗格用 `gutter_side` 将 gutter 放到右侧（镜像排列，折叠图标紧邻文本），并把滚动条放到外侧边缘：

```rust
EditorState::new(window, cx)
    .scrollbar_placement(ScrollbarPlacement::BottomLeft)
    .gutter_side(Side::Right)
```

无论 gutter 位于哪一侧，折叠图标默认紧邻文本，向外依次是行号、[行号槽图标](#行装饰)和[行号槽装饰](#行号槽与概览标尺装饰)的竖条。运行时可用 `set_gutter_side` 切换位置。使用 `gutter_order` 可按从文本向外的顺序列出各列，未列出的列依次排在其后，重复列出的列会被忽略。在 diff 中，这样可以把变更竖条放在文本与行号之间：

```rust
EditorState::new(window, cx).gutter_order([GutterColumn::FoldIcons, GutterColumn::Decorations])
```

运行时可用 `set_gutter_order` 修改顺序。

Editor Diff 示例展示了这两种布局，两个窗格同步滚动。

## 主动补全

`ShowCompletions` 可以在不修改文本的情况下请求补全，**没有默认快捷键**。应用应结合平台习惯选择绑定，避开 Ctrl+Space 等输入法快捷键。Editor 的绑定可以使用 `Input && mode == editor` 条件；现有 `Input` 绑定仍然有效。

```rust
use gpui_kit::component::input::ShowCompletions;

// 从应用命令分发给当前聚焦的 Editor。
window.dispatch_action(Box::new(ShowCompletions), cx);

// 也可以指定 Editor；此方法同时将焦点交给它。
editor.update(cx, |state, cx| state.show_completions(window, cx));
```

菜单使用光标前的标识符前缀，沿用编辑器按字母、数字和下划线识别单词的规则；前缀为空时仍会请求建议。手动请求使用 LSP 的 `INVOKED` 类型，不传触发字符。禁用、只读、没有 provider 或处于 IME 预编辑状态的 Editor 不会发出请求。IME 文本提交后，可以再次调用命令。

补全菜单已打开时，命令保留当前选择。否则，它会取消上一轮浮层请求和 inline suggestion，并关闭 code action 菜单，再请求补全。编辑、移动光标、关闭菜单或失去焦点后，迟到的结果不会重新打开补全。

## 补全中的代码片段

`insert_text_format` 为 `InsertTextFormat::SNIPPET` 的补全项，会按 [LSP 代码片段](https://microsoft.github.io/language-server-protocol/specifications/lsp/3.17/specification/#snippet_syntax)插入：

```rust
CompletionItem {
    label: "clamp".into(),
    text_edit: Some(CompletionTextEdit::Edit(TextEdit {
        range, // 光标前的单词
        new_text: "clamp(${1:min}, ${2:max})$0".into(),
    })),
    insert_text_format: Some(InsertTextFormat::SNIPPET),
    ..Default::default()
}
```

选中后插入的是 `clamp(min, max)`，并选中 `min`。按 Tab 跳到下一个位置，按 Shift+Tab 回到上一个，`$0` 是最后一个；同一个编号出现在多处时，各处一起编辑。到达最后一个位置、按 Escape，或把光标移出这些位置，代码片段就结束，Tab 恢复为缩进。补全菜单打开时，Tab 先交给它；代码片段结束之前不显示行内建议。

在某个位置里又选中一个代码片段，填完里面的会回到外面的。从第二行起，各行沿用当前行的缩进，除非 `insert_text_mode` 是 `AS_IS`。`${1|one,two|}` 直接插入第一个选项，不弹出菜单；变换（transform）不会生效。这类补全项里要写普通的美元符号，请写成 `\$`。

## 用键盘打开悬停提示

`ShowHover` 向 `HoverProvider` 查询光标处的信息，打开与鼠标悬停时相同的悬停浮层，让键盘和读屏用户也能看到。和 `ShowCompletions` 一样，它**没有默认快捷键**。

```rust
use gpui_kit::component::input::ShowHover;

// 从应用命令分发给当前聚焦的 Editor。
window.dispatch_action(Box::new(ShowHover), cx);

// 也可以指定 Editor；此方法同时将焦点交给它。
editor.update(cx, |state, cx| state.show_hover(window, cx));
```

浮层不等待鼠标悬停的延迟，锚定在光标所在的单词，或 provider 返回的范围上。按 Escape、编辑、移动光标或失去焦点都会关闭它；发生过这些操作后，迟到的结果会被丢弃。禁用、没有 provider 或处于 IME 预编辑状态的 Editor 不会发出请求。

## 参数提示

在 `Lsp::signature_help_provider` 上设置 `SignatureHelpProvider` 后，Editor 会在光标上方显示光标所在调用的签名，并高亮正在输入的参数。它对应 LSP 的 `textDocument/signatureHelp` 请求。

```rust
use gpui_kit::component::input::SignatureHelpProvider;

struct Signatures;

impl SignatureHelpProvider for Signatures {
    fn signature_help(
        &self,
        text: &Rope,
        offset: usize,
        context: lsp_types::SignatureHelpContext,
        window: &mut Window,
        cx: &mut App,
    ) -> Task<Result<Option<lsp_types::SignatureHelp>>> {
        // 向语言服务器查询 `offset` 所在的调用。
    }

    // 选择在输入时自动打开，传入服务器的触发字符和重新触发字符。
    fn is_signature_help_trigger(&self, _: usize, new_text: &str, _: &mut App) -> bool {
        new_text == "(" || new_text == ","
    }
}

editor.update(cx, |state, _| {
    state.lsp_mut().signature_help_provider = Some(Rc::new(Signatures));
});
```

只有 `is_signature_help_trigger` 返回 true 时，输入才会打开参数提示，默认实现返回 false。也可以用 `ShowSignatureHelp` 或 `show_signature_help` 从键盘打开；和 `ShowHover` 一样，它**没有默认快捷键**。

参数提示打开期间，每次编辑和移动光标都会再次询问 provider，并设置 `is_retrigger`、把当前显示的结果放在 `active_signature_help` 里。结果为 `None` 或没有任何签名时，参数提示关闭，因此由 provider 判断光标是否已经离开调用。按 Escape 或失去焦点也会关闭它；补全菜单打开时，Escape 先关闭菜单。禁用、没有 provider 或处于 IME 预编辑状态的 Editor 不会发出请求。

浮层显示结果中的当前签名，无论参数标签是字符串还是偏移量，都会高亮当前参数；参数和签名的文档按 Markdown 绘制，与悬停提示相同。当前参数序号超出参数个数时不高亮任何参数。当结果包含多个签名时，参数提示打开期间按 ↑ / ↓ 可在签名之间切换，也可以使用 Alt+↑ / Alt+↓ 或浮层箭头触发的 `SignatureHelpPrevious` / `SignatureHelpNext` action。切换只在本地更新显示，不会重新请求 provider。

## 重命名

在 `Lsp::rename_provider` 上设置 `RenameProvider` 后，可以重命名光标处的符号。它对应 LSP 的 `textDocument/rename` 请求。

```rust
use gpui_kit::component::input::{Rename, RenameProvider};

struct Names;

impl RenameProvider for Names {
    fn rename(
        &self,
        text: &Rope,
        offset: usize,
        new_name: &str,
        window: &mut Window,
        cx: &mut App,
    ) -> Task<Result<Vec<lsp_types::TextEdit>>> {
        // 向语言服务器请求重命名 `offset` 处的符号。
    }
}

editor.update(cx, |state, _| {
    state.lsp_mut().rename_provider = Some(Rc::new(Names));
});

// 和 `ShowHover` 一样，它没有默认快捷键。
cx.bind_keys([KeyBinding::new("f2", Rename, Some("Input && mode == editor"))]);
```

`Rename` 或 Editor 状态上的 `rename` 方法会在符号处打开一个输入框，并选中当前名称。按 Enter 会在一个撤销步骤内应用这些编辑，光标停在新名称之后；如果某处编辑改写的内容更多，则停在整段替换内容之后。按 Escape、名称为空或未改变时，输入框关闭，当前文档的文本不变；移走焦点、把光标滚动到可见区域之外、折叠光标所在的行或把光标移出该符号时也是如此。

默认把光标所在的单词当作符号。实现 `prepare_rename`（对应 LSP 的 `textDocument/prepareRename` 请求）可以返回其他范围或其他初始名称。返回 `None`、错误、空范围或不接触光标的范围时，会显示提示而不打开输入框。

`rename` 返回的错误显示在输入框下方，输入框保持打开以便修改名称。编辑相互重叠，或者没有任何一处接触该符号时，会以同样的方式拒绝。文本、名称或 provider 变化之后才到达的结果会被丢弃。

偏移量是 UTF-8 字节，位置中的列按字符计数，因此需要转换语言服务器的 UTF-16 列。Editor 调用 provider 时正在更新，只能在返回的任务中读取或更新它。

返回的编辑只针对当前 Editor 的文本。语言服务器的结果是 `WorkspaceEdit`：先检查其中的 URI、版本和需要的确认，再返回当前文档的编辑。如果重命名还需要修改其他文件，由 provider 在返回的任务中自行应用那些编辑；不支持修改其他文件的 provider 则返回错误。

修改其他文件应当是任务返回前的最后一步，放在所有可能失败或需要等待的操作之后。文本或输入的名称变化、输入框关闭时，任务会被丢弃，因此在文件之间等待的 provider 可能中途停止。由 `set_value` 或尚未完成的 IME 组字改变名称时，任务会继续，但其结果会被丢弃。这两部分不是原子操作：如果文本或名称恰好在此时变化、输入框恰好在此时关闭，或者返回的编辑被拒绝，其他文件已经修改，而当前文档没有。在 Editor 中撤销只会恢复它自己的文档。

禁用、只读、没有 provider 或处于 IME 预编辑状态的 Editor 不会发出请求。没有设置 `set_overlay_action_handler` 的 Editor 也不会，例如单独使用的 `gpui_base` 无样式 `Editor`。

## 高亮同名引用

在 `Lsp::document_highlight_provider` 上设置的 `DocumentHighlightProvider` 负责查找光标所在名称的各处使用，Editor 为它们加上浅色背景。它对应 LSP 的 `textDocument/documentHighlight` 请求。下面的例子在文本中查找相同的单词：

```rust
use std::rc::Rc;

use gpui_kit::{App, Result, Task, Window};
use gpui_kit::component::input::{DocumentHighlightProvider, Rope, RopeExt as _};
use lsp_types::{DocumentHighlight, Range};

struct SameWord;

impl DocumentHighlightProvider for SameWord {
    fn document_highlights(
        &self,
        text: &Rope,
        offset: usize,
        _: &mut Window,
        cx: &mut App,
    ) -> Task<Result<Vec<DocumentHighlight>>> {
        // 搜索长文本需要时间，因此不在主线程上进行。
        let text = text.clone();
        cx.background_executor().spawn(async move {
            // 在文本末尾，取光标前的单词。
            let word = text.word_at(offset.min(text.len().saturating_sub(1)));
            let mut examined = 0;
            let highlights = text
                .to_string()
                .match_indices(&word)
                .filter_map(|(start, word)| {
                    // 更长的单词只读取一次：它可能多次包含该单词。
                    if start < examined {
                        return None;
                    }
                    let range = text.word_range(start)?;
                    examined = range.end;
                    (range.len() == word.len()).then_some(range)
                })
                .map(|range| DocumentHighlight {
                    range: Range::new(
                        text.offset_to_position(range.start),
                        text.offset_to_position(range.end),
                    ),
                    kind: None,
                })
                .collect();
            Ok(highlights)
        })
    }
}

editor.update(cx, |state, _| {
    state.lsp_mut().document_highlight_provider = Some(Rc::new(SameWord));
});
```

光标在单词上或紧邻单词处短暂停留后，Editor 才会发出请求；选区没有超出一个单词时也一样。`offset` 是光标的字节偏移，或该选区起点的字节偏移。背景由编辑器的前景色淡化而来，类型为 `WRITE` 的范围更明显，绘制在选区和搜索匹配之下，并且只在窗口处于活动状态、Editor 或保持其选区的弹出层（例如上下文菜单）拥有焦点时显示。

把光标移到另一处已高亮的范围时，高亮保持不变。移到别处或编辑文本会清除高亮，等光标再次位于单词处时才重新请求。迟到的结果会被丢弃。禁用或处于 IME 预编辑状态的 Editor 不会发出请求。

返回范围的列按字符计数；如果语言服务器按 UTF-16 码元计数，请先转换。空结果或错误不会高亮任何内容。替换 Editor 的 provider 后，调用 `refresh` 来请求新的 provider。

## 快捷键与矩形列选

以下默认快捷键在编辑器聚焦时生效。macOS 的 Option 对应 Alt 修饰键；Linux 的这些操作不使用 Super/Win。

| 操作 | macOS | Linux | Windows |
| --- | --- | --- | --- |
| 在上方／下方添加光标 | Cmd+Option+↑ / ↓ | Alt+Shift+↑ / ↓ | Ctrl+Alt+↑ / ↓ |
| 逐字符扩展所有选区 | Shift+← / → | Shift+← / → | Shift+← / → |
| 按词扩展所有选区 | Option+Shift+← / → | Ctrl+Shift+← / → | Ctrl+Shift+← / → |
| 鼠标添加光标 | Option+左键点击 | Alt+左键点击 | Alt+左键点击 |
| 矩形列选 | Option+Shift+左键拖动 | Alt+Shift+左键拖动 | Alt+Shift+左键拖动 |
| 只保留活动光标 | Escape | Escape | Escape |

Linux 额外支持与 Ghostty 一致的 Ctrl+Alt+左键拖动列选，以及 Alt+Shift+← / → 按词选择。Windows 额外支持 Alt+Shift+← / → 逐字符选择。三个平台都兼容 Alt/Option+左键拖动列选：单击添加光标，继续拖动则以鼠标按下位置为起点建立新的矩形选区。

在编辑区按住 Alt/Option 时，鼠标指针显示为 `+`。带 Alt 的选择手势优先于 Ctrl/Cmd+点击跳转定义。矩形选区按显示行生成，每行一个选区，短行会截断到已有文本边界。输入和删除同时作用于所有选区。松开鼠标结束拖动，Escape 只保留活动光标（若上下文菜单已打开，则先处理菜单的 Escape）。

使用 ↑ / ↓ 添加光标是累加操作，反向按键不会收缩矩形高度。因此这是多光标编辑与鼠标列选，并非持续的 Vim Visual Block 模式。键盘输入期间光标保持可见，空闲 300ms 后恢复闪烁。

Linux 桌面可能在编辑器收到事件之前拦截快捷键。部分桌面使用 Ctrl+Alt+↑ / ↓ 切换工作区，因此 Linux 默认不绑定这一组合。以上快捷键指键盘重映射后的逻辑修饰键。

## 整行操作

以下 action 作用于选区覆盖的整行：

| Action | 效果 |
| --- | --- |
| `MoveLineUp`、`MoveLineDown` | 与上一行或下一行交换位置 |
| `CopyLineUp`、`CopyLineDown` | 复制一份，并选中上面或下面的那一份 |
| `DeleteLine` | 删除整行，光标保持在原来的列 |

有多个光标时，每个光标处理自己所在的行，相邻的行一起移动。同一行不会被处理两次，撤销一次即可全部还原。折叠的区域算作一行，移动、复制和删除时都是一个整体。只读编辑器不处理这些 action，交给外层的视图。

这些 action **没有默认快捷键**。可以只为编辑器绑定，也可以从菜单派发给当前聚焦的编辑器：

```rust
use gpui_kit::component::input::{MoveLineDown, MoveLineUp};

const EDITOR: Option<&str> = Some("Input && mode == editor");

cx.bind_keys([
    KeyBinding::new("alt-up", MoveLineUp, EDITOR),
    KeyBinding::new("alt-down", MoveLineDown, EDITOR),
]);
```

参数提示打开时，Alt+↑ / Alt+↓ 原本还用来切换签名。这样绑定之后由整行移动占用，仍可以用 ↑ / ↓ 切换签名。

## 搜索

编辑器内置搜索面板。编辑器聚焦时按 `Ctrl-F`（Windows/Linux）或 `Cmd-F`（macOS）打开。`Enter` 跳到下一个匹配，`Shift+Enter` 跳到上一个，`Escape` 关闭面板。

按 `Alt-R`（Windows/Linux）或 `Cmd-Option-R`（macOS），或点击搜索框中的最后一个开关，查询会按 [`regex`](https://docs.rs/regex) crate 的语法作为正则表达式处理。该选项默认关闭。默认情况下，`^` 和 `$` 匹配每一行的开头和结尾。不含任何字符的匹配会被忽略。表达式无效时没有匹配，搜索框会显示为无效状态。

启用后，替换文本可以引用匹配中的捕获组：`$1` 或 `${1}`、`$name`、表示整个匹配的 `$0`，以及表示美元符号的 `$$`。匹配中不存在的捕获组不会插入任何内容。`$1st` 表示第 1 组加上 `st`；编号取到仍对应某个捕获组的最后一位数字为止，因此表达式只有两个捕获组时，`$12` 表示第 1 组加上 `2`。按字面搜索时，替换文本会原样插入。

```rust
// 以代码方式打开查找面板
editor.update(cx, |state, cx| {
    state.open_search(false, cx);
});

// 关闭它
editor.update(cx, |state, cx| {
    state.close_search(cx);
});
```

`Editor` 默认启用搜索。如需禁用：

```rust
editor.update(cx, |state, cx| {
    state.set_searchable(false, cx);
});
```

只读编辑器仍可搜索——替换界面会自动隐藏。

### 自定义搜索界面

搜索引擎不依赖内置面板，应用可以在编辑器的匹配、高亮、滚动和替换之上绘制自己的搜索栏。
`set_search_query` 开始一次搜索，编辑器会一直高亮匹配项，直到调用 `close_search`。
未启用 `searchable` 的编辑器不会打开内置面板，也不拦截 `Ctrl-F` / `Cmd-F`，快捷键会冒泡到上层视图，
应用可以把它绑定到自己的搜索框。

```rust
let editor = cx.new(|cx| EditorState::new(window, cx).searchable(false));

// 从应用自己的搜索框发起搜索
editor.update(cx, |state, cx| {
    state.set_search_query("needle", true, cx);
});

// 在匹配项之间移动，每次调用都会把匹配项滚动到可见区域
editor.update(cx, |state, cx| {
    state.next_search_match(cx);
    state.previous_search_match(cx);
});

// 读取匹配情况："2/5"
let matcher = &editor.read(cx).search_session().matcher;
let label = matcher.label();
let count = matcher.len();
let current = matcher.current(); // 没有匹配时为 None

// 改为搜索正则表达式
editor.update(cx, |state, cx| {
    state.set_search_regex(true, cx);
    state.set_search_query(r"fn \w+\(", true, cx);
});

// 表达式无效时为 true，例如还没有输入完
let invalid = editor.read(cx).search_session().matcher.is_invalid();

// 替换（编辑器可编辑时）
editor.update(cx, |state, cx| {
    state.replace_current_search_match("replacement", window, cx);
    state.replace_all_search_matches("replacement", window, cx);
});

// 结束搜索并清除高亮
editor.update(cx, |state, cx| {
    state.close_search(cx);
});
```

在拥有搜索框的视图上接管快捷键：

```rust
use gpui_kit::component::input::Search;

div()
    .on_action(cx.listener(|this: &mut Self, _: &Search, window, cx| {
        this.search.update(cx, |search, cx| search.focus(window, cx));
    }))
    .child(Editor::new(&this.editor))
```

## 选中相同的内容

`SelectNextOccurrence` 先选中光标处的词，之后每次把下一处相同的内容加为新的选区，到末尾后从头继续。`SelectAllOccurrences` 一次选中所有相同的内容。随后的输入会同时修改全部选区，按 Escape 回到最初的选区。

匹配区分大小写。从光标开始时只匹配整个词，自己选中的文本则在任何位置都匹配。折叠区域里的匹配会让它展开。两个 action 在只读编辑器里同样可用，也不会改变搜索面板的查找内容。

这些 action **没有默认快捷键**。可以只为编辑器绑定，也可以从菜单派发给当前聚焦的编辑器：

```rust
use gpui_kit::component::input::{SelectAllOccurrences, SelectNextOccurrence};

const EDITOR: Option<&str> = Some("Input && mode == editor");

cx.bind_keys([
    #[cfg(target_os = "macos")]
    KeyBinding::new("cmd-d", SelectNextOccurrence, EDITOR),
    #[cfg(target_os = "macos")]
    KeyBinding::new("cmd-shift-l", SelectAllOccurrences, EDITOR),
    #[cfg(not(target_os = "macos"))]
    KeyBinding::new("ctrl-d", SelectNextOccurrence, EDITOR),
    #[cfg(not(target_os = "macos"))]
    KeyBinding::new("ctrl-shift-l", SelectAllOccurrences, EDITOR),
]);
```

## 内嵌提示

在 `Lsp::inlay_hint_provider` 上设置 `InlayHintProvider` 后，Editor 会在字符之间显示简短的标签，
例如推断出的类型，或程序运行时的值。它对应 LSP 的 `textDocument/inlayHint` 请求，标签不属于文本内容。
下面的例子显示 `ready` 是否为真，为真时使用 success 颜色：

```rust
use std::{ops::Range, rc::Rc};

use gpui_kit::{App, Hsla, Result, Task, Window};
use gpui_kit::component::{
    ActiveTheme as _,
    input::{InlayHintProvider, Rope, RopeExt as _},
};
use lsp_types::{InlayHint, InlayHintLabel};

struct Values {
    ready: bool,
}

impl InlayHintProvider for Values {
    fn inlay_hints(
        &self,
        text: &Rope,
        _: Range<usize>,
        _: &mut Window,
        _: &mut App,
    ) -> Task<Result<Vec<InlayHint>>> {
        let hints = text
            .to_string()
            .match_indices("ready")
            .map(|(start, name)| InlayHint {
                position: text.offset_to_position(start + name.len()),
                label: InlayHintLabel::String(self.ready.to_string()),
                kind: None,
                text_edits: None,
                tooltip: None,
                padding_left: Some(true),
                padding_right: None,
                data: Some(self.ready.into()),
            })
            .collect();
        Task::ready(Ok(hints))
    }

    fn inlay_hint_color(&self, hint: &InlayHint, cx: &App) -> Option<Hsla> {
        (hint.data == Some(true.into())).then(|| cx.theme().success)
    }
}

editor.update(cx, |state, _| {
    state.lsp_mut().inlay_hint_provider = Some(Rc::new(Values { ready: true }));
});
```

编辑文本或调用 `refresh` 后，Editor 会重新请求提示。位置中的列按字符计数，
如果语言服务器按 UTF-16 码元计数，需要先转换。

`inlay_hint_color` 是可选的。未实现或返回 `None` 时，提示使用 muted 前景色；编辑器被禁用时，颜色会变淡。
Editor 在绘制时为可见行的每个提示调用它，因此重绘即可更新颜色，该方法也必须足够轻量。
传入的提示与提供者返回时相同：位置不会随之后的编辑移动，`data` 可以保存提供者用来区分提示的信息。

## 文本装饰

```rust
let decorations = editor.update(cx, |state, cx| {
    state.create_decorations_collection(initial_decorations, cx)
});
```

保留返回的 `TextDecorationCollection`，以便更新或清空该调用方的文本样式。
范围会跟随文本编辑；丢弃句柄不会移除装饰。

### 几何范围装饰

使用独立的 `RangeDecorationCollection` 绘制连续填充或一个逻辑像素宽的边框。
它们只参与绘制，不预留行内空间、不添加 widget、不拦截鼠标事件，也不改变键盘焦点。

```rust
use gpui_kit::component::input::{RangeDecoration, RangeDecorationStyle};

let review_ranges = editor.update(cx, |state, cx| {
    state.create_range_decorations_collection(
        vec![
            RangeDecoration::new(0..8).with_style(RangeDecorationStyle::Fill),
            RangeDecoration::new(12..24), // 默认为 Frame。
        ],
        cx,
    )
});

review_ranges.set(vec![RangeDecoration::new(4..16)], cx);
review_ranges.append(vec![RangeDecoration::new(20..28)], cx);
let tracked_ranges = review_ranges.get_ranges(cx);
review_ranges.clear(cx);   // 清空，但保留集合以便复用。
review_ranges.dispose(cx); // 释放集合，使该句柄及其克隆全部失效。
```

每个集合只管理自己的条目，不同扩展不会互相覆盖。丢弃句柄后，集合仍保存在编辑器中；
调用 `dispose` 才会永久释放它。对已释放集合或已销毁编辑器的调用不会产生效果。
单个装饰不需要提供 ID。

范围使用左闭右开的 UTF-8 **字节偏移量**，不是字符下标或行号。起止偏移量向外裁剪到有效
字符边界；空范围、反向范围和完全超出文档的范围会被丢弃。文本装饰和几何装饰共享跟踪规则：

- 在两端插入文字不会扩展范围，在内部插入则会扩展。
- 替换文字时，重叠锚点裁剪到替换区域；删除整个范围会移除该装饰。
- 撤销、重做、`set_value`、`replace_all`（包括格式化）都应用相同的编辑变换。
  装饰**不是**撤销历史中的快照：撤销删除不会恢复已移除的装饰，撤销替换也不会恢复原先的
  内部锚点。如果业务需要这种语义，请依据自己的语义数据重新设置集合。
- 折叠只改变显示投影，不修改存储的范围。完全隐藏的范围不绘制；可见部分按视口裁剪，
  并跟随软换行后的实际字形位置。

填充绘制在边框下方，两者均位于选区和字形下方。同一种样式内，后创建的集合和后加入的
条目覆盖先前的条目。不调用 `with_color` 时，边框使用编辑器前景色，填充使用其 12% 透明度
版本，因此默认颜色会跟随主题变化；显式颜色由应用自行维护。

可见范围查询使用区间索引并跳过折叠的缓冲区范围，不会逐帧扫描全部装饰。设置或追加条目
会重建对应集合的索引；编辑文本时线性更新受影响的集合，不重新排序。
Editor 展示页的 **Decorations** 标签演示了两种集合的组合使用。

### 行号槽与概览标尺装饰

需要在文本之外标记整行（例如版本控制 diff 中新增、修改或删除的行）时，使用这两个集合。
`GutterDecorationCollection` 在 gutter 外侧边缘、行号之前的窄带中绘制标记；
可用 `gutter_order` 通过 `GutterColumn::Decorations` 调整其位置。
`OverviewRulerDecorationCollection` 在垂直滚动条轨道上绘制标记，Monaco 将这条轨道称为概览标尺。
要同时在两处显示标记，请分别创建两个集合。

```rust
use gpui_kit::component::input::{
    GutterDecoration, OverviewRulerDecoration, OverviewRulerLane,
};

let style = &cx.theme().highlight_theme.style;
let (added, deleted) = (style.status.created(cx), style.status.deleted(cx));

let gutter = editor.update(cx, |state, cx| {
    state.create_gutter_decorations_collection(
        vec![
            GutterDecoration::new(10..42).with_color(added), // 标记范围触及的每一行。
            GutterDecoration::new(60..60).with_color(deleted), // 标记从偏移 60 开始的那一行上方的边界。
        ],
        cx,
    )
});
let ruler = editor.update(cx, |state, cx| {
    state.create_overview_ruler_decorations_collection(
        vec![
            OverviewRulerDecoration::new(10..42)
                .with_lane(OverviewRulerLane::Left)
                .with_color(added.opacity(0.6)),
        ],
        cx,
    )
});
```

- 使用非空范围可以标记它触及的每一行，相当于 Monaco 的 `isWholeLine`。结束在行首的范围不标记该行。
  使用**空**范围可以标记行边界，例如被删除的行原来所在的位置。范围位于行首时，标记显示在该行上方；
  位于其他位置时，标记显示在该行下方。没有末尾换行的文档中，`text.len()` 会标记最后一行下方。
  行号槽用竖条表示非空范围，用胶囊表示边界。
- 这两种集合会保留空范围，文本装饰和几何装饰会丢弃空范围。在空范围处插入文字时，文字会插入到范围之后。
  编辑使一个范围变空时，集合会保留它并把它作为边界。它们使用与其他装饰集合相同的句柄和
  `set`/`append`/`clear`/`dispose` 方法。重新计算装饰后，请对整个集合调用 `set`；两次更新之间，
  编辑跟踪会让标记留在原来的行上。
- 只要存在行号槽集合（包括空集合），行号槽就会预留窄带，标记变化时文本不会移动。
  默认宽度为 3 px，可用 `gutter_decorations_width` 或 `set_gutter_decorations_width` 修改。
  如果范围起点位于折叠内部，行号槽会在折叠所在行绘制一条竖条，折叠之后的剩余部分照常标记；
  `with_folded_color` 可以设置折叠所在行那条竖条的颜色。
- 概览标尺有四个分区（lane）。`Left`、`Center`（默认）和 `Right` 各占轨道的三分之一；`Full` 占用整个轨道。
  按惯例，版本控制使用 `Left`，搜索结果使用 `Center`，诊断使用 `Right`。每个标记按所在行占内容高度的比例定位，
  高度至少为 6 px。同一分区中颜色相同且相互接触的标记会合并。
- 标记绘制在滚动条下方，无论滚动条是 Base 提供的还是由 `set_scrollbar_renderer` 提供的。
  滑块淡出时，标记仍然可见。`scrollbar_placement` 放在左侧时，轨道和标记随之移到左边缘；
  自定义滚动条通过 `EditorScrollbarContext::placement` 读取位置。
- 不调用 `with_color` 时，两个集合都使用编辑器前景色。版本控制的颜色可以读取高亮主题中
  Zed 的状态键 `created`、`modified` 和 `deleted`，对应方法为 `status.created(cx)`、
  `status.modified(cx)` 和 `status.deleted(cx)`。缺少对应键时，这些方法分别使用 `success`、
  `warning` 和 `error`。

### 行装饰

`LineDecorationCollection` 以整行为单位绘制：横跨该行的背景色带、行号槽中的图标，或两者兼有。
条目由 `LineDecorationProvider` 提供：编辑器每绘制一帧，都会以当前可见的缓冲区行范围询问它。

```rust
use std::{ops::Range, rc::Rc};

use gpui_kit::App;
use gpui_kit::component::{
    ActiveTheme as _, IconName, IconNamed as _,
    input::{LineDecoration, LineDecorationProvider},
};

/// 从零开始的缓冲区行，已排序。
struct AddedRows(Vec<usize>);

impl LineDecorationProvider for AddedRows {
    fn line_decorations(&self, rows: Range<usize>, cx: &App) -> Vec<LineDecoration> {
        let start = self.0.partition_point(|&row| row < rows.start);
        let end = self.0.partition_point(|&row| row < rows.end);
        self.0[start..end]
            .iter()
            .map(|&row| {
                LineDecoration::new(row)
                    .with_background(cx.theme().success.opacity(0.16))
                    .with_gutter_icon(IconName::Plus.path(), cx.theme().success)
            })
            .collect()
    }

    fn has_gutter_icons(&self) -> bool {
        true
    }
}

let added = editor.update(cx, |state, cx| {
    state.create_line_decorations_collection(Rc::new(AddedRows(vec![2, 3, 7])), cx)
});

added.set_provider(Rc::new(AddedRows(vec![4])), cx); // 下一帧改为询问它。
added.clear(cx);   // 停止绘制，但保留集合以便复用。
added.dispose(cx); // 释放集合，使该句柄及其克隆全部失效。
```

由于每一帧都会重新询问 provider，行由 provider 自己维护：编辑器不会随编辑移动这些行，
替换全文时也不会清空它们，并且会忽略询问范围之外的装饰。请按行为数据建立索引，让回答保持轻量；
在被询问时从 `cx` 读取颜色，使其跟随主题变化。与其他装饰集合一样，各集合相互独立；
后创建的集合绘制在先创建的集合之上。

背景横跨整行（包括行号槽），覆盖该行软换行后的全部显示行，位于当前行高亮、缩进参考线、
选区和文字下方。

行号槽图标是传给 `with_gutter_icon` 的路径对应的 SVG 资源，以给定颜色绘制在边长为行高 60% 的正方形中，
并在所在行垂直居中，因此图标既跟随界面缩放，也跟随编辑器单独设置的 `.text_size(...)`。图标位于独立的列
`GutterColumn::Icons` 中，只在显示行号时出现，与行号之间留有行高 20% 的间距。默认顺序下，该列位于行号外侧；
使用 `gutter_order` 可将其移到更靠近文本的位置，与 IntelliJ IDEA 放置标记的方式一致。只有当某个 provider 的
`has_gutter_icons` 返回 `true` 时才会预留该列，并且对每一行都预留，因此带图标的行滚入或滚出视图时行号槽宽度不变，
只使用背景的编辑器与没有行装饰的编辑器布局相同。其他 provider 的行号槽图标不会绘制。

背景和行号槽图标都不影响命中测试或焦点，也不提供鼠标或键盘操作。

`EditorState::row_bounds(row)` 返回某一行在窗口坐标中实际绘制的区域：多行内联补全下方的行会随
文字一起下移。该行尚未布局时返回 `None`。
Editor 展示页的 **Decorations** 标签用 provider 为最后两行着色。

`EditorState::hit_test(position)` 按最近一次绘制，返回窗口坐标中的某个点落在什么上：文本（附带在该处
单击时光标所在的偏移量），或行号栏（附带所在的 `GutterColumn`，落在边距中时为 `None`）。两种情况下
`row` 都是该点旁边的缓冲区行，`spacer` 表示该点是否位于这一行的间隔行上。在行号栏中，第一行之上和最后
一行之下的 `row` 为 `None`。首次绘制之前以及编辑器之外返回 `None`；它不会改变编辑器对单击的处理，
因此应用可以自行响应在行号栏图标或行号上的按下。

```rust
use gpui_kit::component::input::{GutterColumn, InputHitArea};

if let Some(hit) = editor.read(cx).hit_test(event.position) {
    match hit.area {
        InputHitArea::Gutter { column: Some(GutterColumn::Icons), .. } if !hit.spacer => {
            // 缓冲区行 `hit.row` 的行号栏图标。
        }
        InputHitArea::Text { offset, .. } => { /* 文本，位于 `offset` */ }
        _ => {}
    }
}
```

自定义上下文菜单可以读取 `context_menu_hit()`（打开菜单的那次右键点击时 `hit_test` 的结果），为行号
提供菜单项，再用 `default_context_menu` 在自己的菜单项之后加上内置菜单项。

```rust
use gpui_kit::component::input::{GutterColumn, InputHit, InputHitArea, default_context_menu};

let state = editor.clone();
Editor::new(&editor).context_menu(move |menu, _, cx| {
    let state = state.read(cx);
    let menu = match state.context_menu_hit() {
        Some(InputHit {
            area: InputHitArea::Gutter { column: Some(GutterColumn::LineNumbers), .. },
            row: Some(row),
            ..
        }) => menu.menu(format!("Copy line {}", row + 1), Box::new(CopyLine)).separator(),
        _ => menu,
    };
    default_context_menu(menu, state.context_menu_capabilities())
})
```

`EditorState::display_map()` 返回 `&DisplayMap`，供应用只读查询编辑器拥有的文本映射。
`DisplayMap`、`BufferPoint` 和 `DisplayPoint` 均可从 `gpui_kit::base::input` 或
`gpui_kit::component::input` 导入。编辑器状态负责更新映射；应用可以用它实现自定义缩略图、
同步视图，以及缓冲区坐标与显示坐标之间的转换。

```rust
use gpui_kit::base::input::BufferPoint;

let state = editor.read(cx);
let map = state.display_map();
let count = map.display_row_count();
let rows = map.buffer_line_to_display_row_range(0); // 折叠隐藏的行返回 None
let display = map.buffer_pos_to_display_pos(BufferPoint::new(0, 0));
let buffer = map.display_pos_to_buffer_pos(display);
let version = map.version();
```

映射覆盖整个已准备的文本，包括视口外的行。软换行使用最近准备的布局参数；文本尚未准备时，
映射没有显示行。编辑、重新换行、折叠或填充行变化会改变 `map.version()`。比较同一映射的版本可以判断
何时需要重新查询；滚动不会改变版本。

映射不包含内联补全的额外行。显示行序号乘以行高表示文本映射位置，不一定是实际绘制位置：
多行内联补全会把后续文本向下推，而映射和版本不变。可见行的实际几何信息应通过 `row_bounds` 获取。

缓冲区和显示坐标的序号均从零开始。被折叠隐藏的缓冲区行没有显示行范围（返回 `None`）；
缓冲区位置与显示位置之间的转换使用映射的坐标转换方法。

### 填充行

`Spacer` 是位于某个缓冲区行上方或下方的一组空白行。它不包含文本：没有行号，光标会跳过它，
点击它会落到旁边的文本行上，行装饰、选区、搜索匹配和内联颜色都不会覆盖它。它的行与其他显示行一样，
因此滚动高度、滚动到某一行以及 `row_bounds` 都会把它计算在内。并排显示的两个编辑器可以用填充行补齐
较矮的行，使两侧对应的行无论各自如何换行都从同一高度开始，就像并排 diff 那样。

```rust
use std::{ops::Range, rc::Rc};

use gpui_kit::{App, WeakEntity};
use gpui_kit::component::input::{EditorState, Spacer, SpacerProvider};

/// 为每一行补上 `other` 中同一行因换行而多出的行数。
struct Level {
    this: WeakEntity<EditorState>,
    other: WeakEntity<EditorState>,
}

impl SpacerProvider for Level {
    fn spacers(&self, lines: Range<usize>, cx: &App) -> Vec<Spacer> {
        let (Some(this), Some(other)) = (self.this.upgrade(), self.other.upgrade()) else {
            return Vec::new();
        };
        let rows = |editor: &EditorState, line| {
            editor
                .display_map()
                .buffer_line_to_display_row_range(line)
                .map_or(0, |rows| rows.len())
        };
        let (this, other) = (this.read(cx), other.read(cx));
        lines
            .filter_map(|line| {
                let (own, theirs) = (rows(this, line), rows(other, line));
                (theirs > own).then(|| Spacer::below(line, theirs - own))
            })
            .collect()
    }
}

let level = Rc::new(Level {
    this: left.downgrade(),
    other: right.downgrade(),
});
left.update(cx, |state, cx| state.set_spacer_provider(Some(level), cx));
```

与行装饰不同，填充行会推动其下方的所有行，因此编辑器一次性询问所有行的填充行并保留结果：设置 provider 时、
编辑之后、文本重新换行或折叠变化之后，以及调用 `refresh_spacers` 时。询问发生在布局阶段，此时文本已按编辑器的
宽度完成换行，并且不在编辑器的任何更新之内，因此 provider 可以读取本编辑器和其他编辑器。若结果依赖另一个
编辑器的行，请在该编辑器的 `display_map().version()` 变化时调用 `refresh_spacers`。`Spacer::above(0, rows)`
在文本顶部补行，`with_background` 为这些行（包括行号槽）填充颜色。位于折叠隐藏的行或最后一行之后的填充行不会显示。

在显示映射中，填充行也是显示行：`display_row_count()` 会计入它们，`buffer_line_to_display_row_range(line)`
只包含该行文本所占的行，`display_row_to_buffer_line(row)` 把填充行视为它旁边的那一行，`is_spacer_row(row)`
用于区分填充行和文本行。填充行变化时 `version()` 也会变化，因此按版本缓存的行映射不会过期；provider 返回与当前相同的填充行时版本不变，
所以在版本变化时调用 `refresh_spacers` 最终会稳定下来。

## 值与事件

```rust
let source = editor.read(cx).value();

editor.update(cx, |state, cx| {
    state.set_value(new_source, window, cx);
});
```

`EditorState` 会发出 `InputEvent::Change`、`Focus` 和 `Blur` 等事件。

需要增量同步时，请订阅 `InputEditsEvent`。每个事件都包含自己的有序编辑记录和每次编辑后的
文档，即使多次变更一起排队也能正确对应。`set_value` 是静默操作，不会发出这两种事件。

需要在编辑器视图之间保留选区方向时，请一起保存 `selected_range()` 和
`is_selection_reversed()`，再通过 `set_selected_range_with_direction(range, reversed, cx)`
恢复。范围使用 UTF-8 字节偏移；`set_selected_range` 仍将空范围视为光标位置。

有多个光标时，请改为保存 `selections()`，再通过 `set_selections(selections, cx)` 恢复。
每个选区由范围和是否反向组成，当前活动的选区排在第一个。

## 按内容定高

`display_map().wrap_row_count()` 返回文本软换行后占用的行数，只读编辑器可以据此按内容设定高度。布局会在第一帧计算它；如果需要在此之前得到行数，请在设置值之后，用字体、字号和文本区宽度调用 `prewrap`：

```rust
use gpui_kit::component::ActiveTheme as _;

let editor = cx.new(|cx| {
    let mut state = EditorState::new(window, cx)
        .line_number(false)
        .default_value(snippet);
    let mut font = window.text_style().font();
    font.family = cx.theme().mono_font_family.clone();
    state.prewrap(font, cx.theme().mono_font_size, width, cx);
    state
});
let rows = editor.read(cx).display_map().wrap_row_count();
```

`width` 是编辑器宽度减去内边距；显示行号时还要减去行号栏宽度。折叠的行仍计入行数。
字体和字号必须与编辑器实际使用的文本样式一致。此示例使用主题默认值；如果自定义了编辑器的字体或字号，请将相同的值传给 `prewrap`。

## 字体

Editor 默认使用主题中的等宽字体 —— `mono_font_family` 和 `mono_font_size`，行高为字号的
1.5 倍。这只是默认值：在 Editor 上设置的文本样式会覆盖它，行高跟随字号变化。
未单独设置行号字体时，行号也使用正文的字体和字号。
主题加载时会核对平台默认等宽字体（`Menlo`、`Consolas`、`DejaVu Sans Mono`）是否已安装，
缺失时换成已安装的等宽字体，再不行退到 `.SystemUIFont`；你自己指定的字体族则原样使用。

```rust
Editor::new(&editor).text_sm()

Editor::new(&editor)
    .font_family("JetBrains Mono")
    .text_size(px(15.))
```

这些就是所有元素都有的 [`Styled`](https://docs.rs/gpui/latest/gpui/trait.Styled.html)
方法，`font_weight`、`line_height` 用法相同。

### 行号样式

在每个 `Editor` 上设置行号样式，只指定需要覆盖继承默认值的属性：

```rust
use gpui_kit::{px, rems, component::{ActiveTheme as _, input::{Editor, GutterStyle}}};

// 使用 rems，让间距和字号随界面缩放保持比例。
Editor::new(&editor).gutter_style(
    GutterStyle::default()
        .with_gap(rems(0.75))
        .with_line_number_color(cx.theme().muted_foreground)
        .with_active_line_number_color(cx.theme().foreground)
        .with_line_number_font_family("JetBrains Mono")
        .with_line_number_font_size(rems(0.875)),
);

// 需要让行号栏保持固定的逻辑像素尺寸时使用 px。
// 这些值不会随界面缩放。
// AbsoluteLength 由 GPUI 直接解析，行号栏不添加任何缩放逻辑。
Editor::new(&editor).gutter_style(
    GutterStyle::default()
        .with_gap(px(12.))
        .with_line_number_font_size(px(14.)),
)
```

未指定的属性沿用编辑器现有默认值：间距固定为 6px，
普通行号和当前行号分别使用编辑器的次要前景色和前景色，字体及字号跟随正文。
显式设置的透明色会保留。间距位于行号和折叠控件区域与正文之间，
但仍属于 gutter：`editor.gutter.background` 也会覆盖这段间距。
行号字体和字号同时用于宽度测量与绘制，不会改变正文的字体或行高。

`with_gap` 和 `with_line_number_font_size` 接受 `impl Into<AbsoluteLength>`，
与 GPUI 的字号使用相同的长度类型。`rems(...)` 随窗口当前的 rem 大小缩放，`px(...)` 保持固定。
`rems(0.75)` 与 `gap_3()` 相同，窗口的 rem 大小为 24px 时解析为 18px。
读取方法返回配置的 `AbsoluteLength`，保留原始单位。未指定行号字体或字号时直接继承正文样式。
正文需要跟随界面缩放时，请使用 `text_size(rems(...))` 或 `text_sm()` 等相对尺寸方法。

`GutterStyle` 的读取方法使用属性名，
例如 `gap()` 和 `line_number_color()`。
后续渲染时省略 `gutter_style` 即恢复继承的默认值。
`GutterStyle` 属于 Component，不会存入 Base 的编辑器状态。
Component 在每帧测量行号区域并整形可见行号；Base 使用结果处理定位、换行、滚动和指针坐标。
直接使用 Base 的应用可通过 `Editor::with_line_number_renderer` 和
`EditorLineNumberRenderer` 提供计算后的尺寸和整形后的行号。

行号在折叠控件之前右对齐。行号区域按指定字体中最宽的数字为每一位预留宽度，
至少预留三位，最多七位。

## 尺寸

Editor 与 Input、Textarea 放在同一个表单中时，可以通过 `Sizable` 设置相同的尺寸档位，
协调它们的内边距和密度，使样式表现保持一致。Editor 的代码字体仍由自身的字体样式独立配置。

```rust
Editor::new(&editor).large()
Editor::new(&editor) // medium（默认）
Editor::new(&editor).xsmall()
```

与 `Textarea` 不同，尺寸只改变代码四周的内边距，不改变字号（见[字体](#字体)）。`xsmall` 去掉代码上下的内边距。

## 外观

```rust
Editor::new(&editor)
    .h(px(480.))
    .bordered(true)
    .disabled(false)
    .readonly(false)
    .aria_label("Rust 源代码")
```

预览文件但不允许修改时使用 `readonly`。与 `disabled` 不同，只读编辑器保持正常外观，仍然可以聚焦、选中、复制和搜索，只是拒绝用户对内容的修改。`set_value` 等程序调用不受影响。

```rust
Editor::new(&editor).readonly(true)
```

Editor 聚焦时不会应用单行 Input 的焦点边框效果。gutter、当前行背景和滚动条会作为同一个编辑器表面对齐绘制。

前后缀、密码显示切换和清除按钮只属于单行 Input。Editor 的工具栏和操作按钮应组合在组件外部。
