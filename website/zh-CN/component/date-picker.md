---
title: DatePicker
description: 支持单日期和日期范围选择的日历选择器组件。
---

# DatePicker

DatePicker 是一个灵活的日期选择组件，内置日历界面，支持单日期选择、日期范围选择、自定义格式、禁用日期和预设范围。

## 导入

```rust
use gpui_kit::component::{
    date_picker::{DatePicker, DatePickerState, DateRangePreset, DatePickerEvent, DateTime},
    calendar::{Date, Matcher},
    time_field::{HourCycle, TimePrecision},
};
```

## 用法

### 基础 Date Picker

```rust
let date_picker = cx.new(|cx| DatePickerState::new(window, cx));

DatePicker::new(&date_picker)
```

### 设置初始日期

```rust
use jiff::ZonedDateTime;

let date_picker = cx.new(|cx| {
    let mut picker = DatePickerState::new(window, cx);
    picker.set_date(ZonedDateTime::now().date(), window, cx);
    picker
});

DatePicker::new(&date_picker)
```

### 日期范围选择

```rust
use jiff::{ToSpan as _, ZonedDateTime};

let range_picker = cx.new(|cx| DatePickerState::range(window, cx));

DatePicker::new(&range_picker)
    .number_of_months(2)

let range_picker = cx.new(|cx| {
    let now = ZonedDateTime::now().date();
    let mut picker = DatePickerState::new(window, cx);
    picker.set_date(
        (now, now + 7.days()),
        window,
        cx,
    );
    picker
});

DatePicker::new(&range_picker)
    .number_of_months(2)
```

### 日期与时间

设置 `time_precision` 后即可同时编辑具体时间。弹层会在日历下方显示时间字段，选择日期后弹层保持打开，方便接着调整时间。每次修改都会立即触发事件。再次点击已选中的日期（或直接双击某个日期）即可确认并关闭弹层，按 Enter、Escape 或点击弹层外部同样可以关闭。

```rust
use jiff::civil;

let date_time_picker = cx.new(|cx| {
    DatePickerState::new(window, cx)
        .time_precision(TimePrecision::Minute) // 或 TimePrecision::Second
        .default_time(civil::time(9, 0, 0, 0))
});

DatePicker::new(&date_time_picker)
```

时间默认使用 24 小时制。通过 `hour_cycle` 可以切换为带上午/下午（AM/PM）段的 12 小时制：

```rust
DatePickerState::new(window, cx)
    .time_precision(TimePrecision::Minute)
    .hour_cycle(HourCycle::H12) // 09:30 PM
```

`default_time` 是用户修改前日期所带的时间，默认为 `00:00`。默认情况下，每个日期都按 `%Y/%m/%d` 显示。只有在单日期模式下设置了 `time_precision`，日期后才会显示时间：

| `time_precision` | `HourCycle::H23`（默认） | `HourCycle::H12` |
| --- | --- | --- |
| `TimePrecision::Minute` | `%H:%M` | `%I:%M %p` |
| `TimePrecision::Second` | `%H:%M:%S` | `%I:%M:%S %p` |

用 `date_time` 和 `set_date_time` 读写完整的值；`date` 和 `set_date` 仍然只处理日期部分，并保留当前时间。

```rust
use jiff::ZonedDateTime;

date_time_picker.update(cx, |state, cx| {
    state.set_date_time(ZonedDateTime::now().datetime(), window, cx);
});

if let DateTime::Single(Some(at)) = date_time_picker.read(cx).date_time() {
    println!("Selected {at}");
}
```

范围模式即使设置了 `time_precision` 也只编辑日期。需要带时间的范围时，把两个 picker 并排放置，由业务层校验先后顺序：

```rust
h_flex()
    .gap_2()
    .child(DatePicker::new(&start_picker))
    .child("–")
    .child(DatePicker::new(&end_picker))
```

在时间字段中，Up/Down 调整当前选中的段，Left/Right 和 Tab/Shift-Tab 在段之间移动，输入数字会填入当前段并自动跳到下一段，`a`/`p` 切换上午或下午，Backspace 重置当前段。

### 自定义日期格式

使用 `date_format` 指定固定的 Jiff `strftime` 格式。它会替换整个默认格式，如需显示时间，请在格式中写明时间字段。选择日期范围时，DatePicker 会分别格式化起止日期，再用 ` - ` 连接。

```rust
let date_picker = cx.new(|cx| {
    DatePickerState::new(window, cx)
        .date_format("%Y-%m-%d")
});

DatePicker::new(&date_picker)

// Other format examples:
// "%m/%d/%Y" -> 12/25/2023
// "%B %d, %Y" -> December 25, 2023
// "%d %b %Y" -> 25 Dec 2023
```

要用应用的本地化库格式化整个选中值，或自定义日期范围的显示方式，可以使用 `date_formatter`。回调收到的 `DateTime` 包含每个日期对应的时间。下面的示例只比较日期部分，起止日期相同时只显示一次：

```rust
let range_picker = cx.new(|cx| {
    DatePickerState::range(window, cx).date_formatter(|value| match value.date() {
        Date::Range(Some(start), Some(end)) if start == end => start.to_string(),
        dates => dates.to_string(),
    })
});

DatePicker::new(&range_picker)
```

只有选中单个日期或选齐起止日期后，DatePicker 才会调用回调。如果已保存的值为空或范围不完整，字段会显示占位文本。在日历中重新选择范围时，字段会保留原来的范围，直到选中第二个日期。

字段显示的文本和可访问值都来自回调的返回值。如果同时调用 `date_format` 和 `date_formatter`，以最后一次调用为准。

选中值完整时，每次渲染都会执行回调，请避免在回调中进行耗时操作。在回调内读取应用当前的语言和地区设置，这样切换设置后，下次渲染就会按新设置显示。

### 占位文本

```rust
DatePicker::new(&date_picker)
    .placeholder("Select a date...")
```

### 可访问性

给 Date Picker 一个不随日期变化的名称。所选日期是它的可访问值：

```rust
DatePicker::new(&date_picker)
    .accessibility_label("Due date")
```

### 可清空

```rust
DatePicker::new(&date_picker)
    .cleanable(true)
```

### 不同尺寸

```rust
DatePicker::new(&date_picker).large()
DatePicker::new(&date_picker)
DatePicker::new(&date_picker).small()
```

### 禁用状态

```rust
DatePicker::new(&date_picker).disabled(true)
```

### 自定义外观

```rust
DatePicker::new(&date_picker).appearance(false)

div()
    .border_b_2()
    .px_6()
    .py_3()
    .border_color(cx.theme().border)
    .bg(cx.theme().secondary)
    .child(DatePicker::new(&date_picker).appearance(false))
```

## 日期限制

### 禁用周末

```rust
use gpui_kit::component::calendar;

let date_picker = cx.new(|cx| {
    DatePickerState::new(window, cx)
        .disabled_matcher(vec![0, 6])
});

DatePicker::new(&date_picker)
```

### 禁用日期区间

```rust
use jiff::{ToSpan as _, ZonedDateTime};

let now = ZonedDateTime::now().date();

let date_picker = cx.new(|cx| {
    DatePickerState::new(window, cx)
        .disabled_matcher(calendar::Matcher::range(
            Some(now),
            now.checked_add(7.days()).ok(),
        ))
});

DatePicker::new(&date_picker)
```

### 禁用日期间隔

```rust
let date_picker = cx.new(|cx| {
    DatePickerState::new(window, cx)
        .disabled_matcher(calendar::Matcher::interval(
            Some(now),
            now.checked_add(5.days()).ok()
        ))
});

DatePicker::new(&date_picker)
```

### 自定义禁用规则

```rust
let date_picker = cx.new(|cx| {
    DatePickerState::new(window, cx)
        .disabled_matcher(calendar::Matcher::custom(|date| {
            date.day0() < 5
        }))
});

DatePicker::new(&date_picker)

let date_picker = cx.new(|cx| {
    DatePickerState::new(window, cx)
        .disabled_matcher(calendar::Matcher::custom(|date| {
            date.weekday() == jiff::civil::Weekday::Monday
        }))
});
```

## 自定义年份范围

默认情况下，日期选择器在年份选择模式下会显示以今天为中心前后各 50 年。可通过 `set_year_range` 配置更大的范围——例如用于生日选择，需要回溯到 1900 年。

`range` 参数使用**半开区间** `(start, end)`，`end` **不包含**在内。若要包含当前年份，传入 `(1900, current_year + 1)`。

```rust
// 生日选择器：允许选择 1900 年到当前年（含）
let birthday_picker = cx.new(|cx| {
    let current_year = i32::from(jiff::ZonedDateTime::now().year());
    let mut picker = DatePickerState::new(window, cx)
        .date_format("%Y-%m-%d");
    picker.set_year_range((1900, current_year + 1), cx);
    picker
});

DatePicker::new(&birthday_picker)
    .cleanable(true)
    .placeholder("选择生日")
```

`set_year_range` 对单日期和范围两种模式均有效。

## 今天所用的时区

日历会标出今天；还没有选择日期时，它打开今天所在的月份。默认情况下，“今天”取系统时区的日期。如果选择器所代表的日期属于另一个时区，就用 `time_zone` 让“今天”按那个时区计算——例如，报表里的每一天都是 UTC 日期。

```rust
use jiff::tz::TimeZone;

let report_days = cx.new(|cx| DatePickerState::range(window, cx).time_zone(TimeZone::UTC));
```

之后可以用 `set_time_zone` 修改，例如用户为报表换了一个时区；传入 `None` 则恢复为系统时区：

```rust
let paris = TimeZone::get("Europe/Paris")?;
report_days.update(cx, |state, cx| state.set_time_zone(Some(paris), cx));
```

## 预设范围

### 单日期预设

```rust
use jiff::{ToSpan as _, ZonedDateTime};

let today = ZonedDateTime::now().date();

let presets = vec![
    DateRangePreset::single(
        "Yesterday",
        today - 1.day(),
    ),
    DateRangePreset::single(
        "Last Week",
        today - 1.week(),
    ),
    DateRangePreset::single(
        "Last Month",
        today - 30.days(),
    ),
];

DatePicker::new(&date_picker)
    .presets(presets)
```

### 日期范围预设

```rust
let range_presets = vec![
    DateRangePreset::range(
        "Last 7 Days",
        today - 7.days(),
        today,
    ),
    DateRangePreset::range(
        "Last 30 Days",
        today - 30.days(),
        today,
    ),
    DateRangePreset::range(
        "Last 90 Days",
        today - 90.days(),
        today,
    ),
];

DatePicker::new(&date_picker)
    .number_of_months(2)
    .presets(range_presets)
```

## 处理选择事件

```rust
let date_picker = cx.new(|cx| DatePickerState::new(window, cx));

cx.subscribe(&date_picker, |view, _, event, _| {
    match event {
        DatePickerEvent::Change(value) => {
            match value.date() {
                Date::Single(Some(selected_date)) => {
                    println!("Single date selected: {}", selected_date);
                }
                Date::Range(Some(start), Some(end)) => {
                    println!("Date range selected: {} to {}", start, end);
                }
                Date::Range(Some(start), None) => {
                    println!("Range start selected: {}", start);
                }
                _ => {
                    println!("Date cleared");
                }
            }
        }
    }
});
```

## 显示多个月份

```rust
DatePicker::new(&date_picker)
    .number_of_months(2)

DatePicker::new(&date_picker)
    .number_of_months(3)
```

## 高级示例

### 仅工作日可选

```rust
use jiff::civil::Weekday;

let business_days_picker = cx.new(|cx| {
    DatePickerState::new(window, cx)
        .disabled_matcher(calendar::Matcher::custom(|date| {
            matches!(date.weekday(), Weekday::Saturday | Weekday::Sunday)
        }))
});

DatePicker::new(&business_days_picker)
    .placeholder("Select business day")
```

### 限制最大范围

```rust
let max_30_days_picker = cx.new(|cx| DatePickerState::range(window, cx));

cx.subscribe(&max_30_days_picker, |view, picker, event, _| {
    match event {
        DatePickerEvent::Change(value) => {
            let Date::Range(Some(start), Some(end)) = value.date() else {
                return;
            };
            let duration = (end - start).get_days();
            if duration > 30 {
                picker.update(cx, |state, cx| {
                    state.set_date(Date::Range(Some(start), None), window, cx);
                });
            }
        }
    }
});

DatePicker::new(&max_30_days_picker)
    .number_of_months(2)
    .placeholder("Select up to 30 days")
```

### 季度预设

```rust
use jiff::{ZonedDateTime, civil};

fn quarter_start(year: i16, quarter: i8) -> civil::Date {
    let month = (quarter - 1) * 3 + 1;
    civil::date(year, month, 1)
}

fn quarter_end(year: i16, quarter: i8) -> civil::Date {
    let month = quarter * 3;
    civil::date(year, month, 1).last_of_month()
}

let year = ZonedDateTime::now().year();
let quarterly_presets = vec![
    DateRangePreset::range("Q1", quarter_start(year, 1), quarter_end(year, 1)),
    DateRangePreset::range("Q2", quarter_start(year, 2), quarter_end(year, 2)),
    DateRangePreset::range("Q3", quarter_start(year, 3), quarter_end(year, 3)),
    DateRangePreset::range("Q4", quarter_start(year, 4), quarter_end(year, 4)),
];

DatePicker::new(&date_picker)
    .presets(quarterly_presets)
```

## 示例

### 事件日期选择

```rust
let event_date = cx.new(|cx| {
    let mut picker = DatePickerState::new(window, cx)
        .date_format("%B %d, %Y")
        .disabled_matcher(calendar::Matcher::custom(|date| {
            *date < ZonedDateTime::now().date()
        }));
    picker
});

DatePicker::new(&event_date)
    .placeholder("Choose event date")
    .cleanable(true)
```

### 预订系统日期范围

```rust
let booking_range = cx.new(|cx| DatePickerState::range(window, cx));

let booking_presets = vec![
    DateRangePreset::range("This Weekend", /* weekend dates */),
    DateRangePreset::range("Next Week", /* next week dates */),
    DateRangePreset::range("This Month", /* this month dates */),
];

DatePicker::new(&booking_range)
    .number_of_months(2)
    .presets(booking_presets)
    .placeholder("Select check-in and check-out dates")
```

### 财务周期选择

```rust
let financial_period = cx.new(|cx| {
    DatePickerState::range(window, cx)
        .date_format("%Y-%m-%d")
});

DatePicker::new(&financial_period)
    .number_of_months(3)
    .presets(quarterly_presets)
    .placeholder("Select reporting period")
```
