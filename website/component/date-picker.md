---
title: DatePicker
description: A date picker component for selecting single dates or date ranges with calendar interface.
---

# DatePicker

A flexible date picker component with calendar interface that supports single date selection, date range selection, custom date formatting, disabled dates, and preset ranges.

## Import

```rust
use gpui_kit::component::{
    date_picker::{DatePicker, DatePickerState, DateRangePreset, DatePickerEvent, DateTime},
    calendar::{Date, Matcher},
    time_field::{HourCycle, TimePrecision},
};
```

## Usage

### Basic Date Picker

```rust
let date_picker = cx.new(|cx| DatePickerState::new(window, cx));

DatePicker::new(&date_picker)
```

### With Initial Date

```rust
use jiff::ZonedDateTime;

let date_picker = cx.new(|cx| {
    let mut picker = DatePickerState::new(window, cx);
    picker.set_date(ZonedDateTime::now().date(), window, cx);
    picker
});

DatePicker::new(&date_picker)
```

### Date Range Picker

```rust
use jiff::{ToSpan as _, ZonedDateTime};

// Range mode picker
let range_picker = cx.new(|cx| DatePickerState::range(window, cx));

DatePicker::new(&range_picker)
    .number_of_months(2) // Show 2 months for easier range selection

// With initial range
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

### Date and Time

Set a `time_precision` to edit the time of day as well. The popup then shows a
time field below the calendar and stays open after a date is picked, so the
time can be adjusted next. Every edit is reported as it happens. Clicking the
selected date again — or double-clicking a date — confirms it and closes the
popup, as do Enter, Escape and a click outside.

```rust
use jiff::civil;

let date_time_picker = cx.new(|cx| {
    DatePickerState::new(window, cx)
        .time_precision(TimePrecision::Minute) // or TimePrecision::Second
        .default_time(civil::time(9, 0, 0, 0))
});

DatePicker::new(&date_time_picker)
```

The time uses a 24-hour clock by default. Use `hour_cycle` for a 12-hour clock
with an AM/PM segment:

```rust
DatePickerState::new(window, cx)
    .time_precision(TimePrecision::Minute)
    .hour_cycle(HourCycle::H12) // 09:30 PM
```

`default_time` is the time a date gets before the user edits it, `00:00`
unless configured. By default, the picker displays `%Y/%m/%d` for each date.
Only a single-date picker with `time_precision` set appends a time:

| `time_precision` | `HourCycle::H23` (default) | `HourCycle::H12` |
| --- | --- | --- |
| `TimePrecision::Minute` | `%H:%M` | `%I:%M %p` |
| `TimePrecision::Second` | `%H:%M:%S` | `%I:%M:%S %p` |

Read and write the whole value with `date_time` and `set_date_time`; `date`
and `set_date` still address the date part and keep the current time.

```rust
use jiff::ZonedDateTime;

date_time_picker.update(cx, |state, cx| {
    state.set_date_time(ZonedDateTime::now().datetime(), window, cx);
});

if let DateTime::Single(Some(at)) = date_time_picker.read(cx).date_time() {
    println!("Selected {at}");
}
```

A range picker edits dates only, even with a `time_precision`. For a range
with times, place two pickers side by side and validate the order in the
owner:

```rust
h_flex()
    .gap_2()
    .child(DatePicker::new(&start_picker))
    .child("–")
    .child(DatePicker::new(&end_picker))
```

In the time field, Up/Down change the selected segment, Left/Right and
Tab/Shift-Tab move between segments, digits type a value and advance to the
next segment, `a`/`p` set AM or PM, and Backspace resets the segment.

### With Custom Date Format

Use `date_format` for a fixed Jiff `strftime` pattern. It replaces the entire
default format, so include time fields if you want to display them. For a
range, the picker applies the pattern to each date and joins them with ` - `.

```rust
let date_picker = cx.new(|cx| {
    DatePickerState::new(window, cx)
        .date_format("%Y-%m-%d") // ISO format
});

DatePicker::new(&date_picker)

// Other format examples:
// "%m/%d/%Y" -> 12/25/2023
// "%B %d, %Y" -> December 25, 2023
// "%d %b %Y" -> 25 Dec 2023
```

Use `date_formatter` to format the whole selection with your app's localization
library or to customize how a range reads. The callback receives a `DateTime`,
including the time of day for each date. This example compares just the dates
so a range on the same day displays that date once:

```rust
let range_picker = cx.new(|cx| {
    DatePickerState::range(window, cx).date_formatter(|value| match value.date() {
        Date::Range(Some(start), Some(end)) if start == end => start.to_string(),
        dates => dates.to_string(),
    })
});

DatePicker::new(&range_picker)
```

The picker calls the formatter only for a selected date or a range with both
endpoints. An empty or incomplete stored value shows the placeholder. When
replacing a range in the calendar, the field keeps the previous range until
you select the second date.

The field and its accessible value share the returned text. If you call both
`date_format` and `date_formatter`, the last call wins.

Keep the callback cheap: it runs on every render with a complete selection.
Read the current locale inside the callback so a locale change takes effect
on the next render.

### With Placeholder

```rust
DatePicker::new(&date_picker)
    .placeholder("Select a date...")
```

### Accessibility

Give the picker a name that stays the same when the date changes. The selected date is its accessible value:

```rust
DatePicker::new(&date_picker)
    .accessibility_label("Due date")
```

### Cleanable Date Picker

```rust
DatePicker::new(&date_picker)
    .cleanable(true) // Show clear button when date is selected
```

### Different Sizes

```rust
DatePicker::new(&date_picker).large()
DatePicker::new(&date_picker) // medium (default)
DatePicker::new(&date_picker).small()
```

### Disabled State

```rust
DatePicker::new(&date_picker).disabled(true)
```

### Custom Appearance

```rust
// Without default styling
DatePicker::new(&date_picker).appearance(false)

// Use in custom container
div()
    .border_b_2()
    .px_6()
    .py_3()
    .border_color(cx.theme().border)
    .bg(cx.theme().secondary)
    .child(DatePicker::new(&date_picker).appearance(false))
```

## Date Restrictions

### Disabled Weekends

```rust
use gpui_kit::component::calendar;

let date_picker = cx.new(|cx| {
    DatePickerState::new(window, cx)
        .disabled_matcher(vec![0, 6]) // Sunday=0, Saturday=6
});

DatePicker::new(&date_picker)
```

### Disabled Date Range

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

### Disabled Date Interval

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

### Custom Disabled Dates

```rust
// Disable first 5 days of each month
let date_picker = cx.new(|cx| {
    DatePickerState::new(window, cx)
        .disabled_matcher(calendar::Matcher::custom(|date| {
            date.day0() < 5
        }))
});

DatePicker::new(&date_picker)

// Disable all Mondays
let date_picker = cx.new(|cx| {
    DatePickerState::new(window, cx)
        .disabled_matcher(calendar::Matcher::custom(|date| {
            date.weekday() == jiff::civil::Weekday::Monday
        }))
});
```

## Custom Year Range

By default, the date picker shows 50 years before and after the current year in year selection mode. Use `set_year_range` to configure a different range — for example, a birthday picker that goes back to 1900.

The `range` argument uses a **half-open interval** `(start, end)` where `end` is **exclusive**. Pass `(1900, current_year + 1)` to include `current_year`.

```rust
// Birthday picker: allow years from 1900 to the current year (inclusive)
let birthday_picker = cx.new(|cx| {
    let current_year = i32::from(jiff::ZonedDateTime::now().year());
    let mut picker = DatePickerState::new(window, cx)
        .date_format("%Y-%m-%d");
    picker.set_year_range((1900, current_year + 1), cx);
    picker
});

DatePicker::new(&birthday_picker)
    .cleanable(true)
    .placeholder("Select birthday")
```

`set_year_range` works for both single-date and range-mode pickers.

## Time Zone of Today

The calendar marks today, and opens on today's month when no date is picked. By default, today is the date in the system's time zone. Use `time_zone` when the dates the picker stands for are in another zone, so that today is the date there — for example, a report whose days are UTC days.

```rust
use jiff::tz::TimeZone;

let report_days = cx.new(|cx| DatePickerState::range(window, cx).time_zone(TimeZone::UTC));
```

`set_time_zone` changes it later, for example when the user picks another zone for the report, and `None` goes back to the system's time zone:

```rust
let paris = TimeZone::get("Europe/Paris")?;
report_days.update(cx, |state, cx| state.set_time_zone(Some(paris), cx));
```

## Preset Ranges

### Single Date Presets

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

### Date Range Presets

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

## Handle Date Selection Events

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

## Multiple Months Display

```rust
// Show 2 months side by side (useful for date ranges)
DatePicker::new(&date_picker)
    .number_of_months(2)

// Show 3 months
DatePicker::new(&date_picker)
    .number_of_months(3)
```

## Advanced Examples

### Business Days Only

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

### Date Range with Max Duration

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
                // Reset to start date only if range exceeds 30 days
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

### Quarter Presets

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

## Examples

### Event Date Picker

```rust
let event_date = cx.new(|cx| {
    let mut picker = DatePickerState::new(window, cx)
        .date_format("%B %d, %Y")
        .disabled_matcher(calendar::Matcher::custom(|date| {
            // Disable past dates
            *date < ZonedDateTime::now().date()
        }));
    picker
});

DatePicker::new(&event_date)
    .placeholder("Choose event date")
    .cleanable(true)
```

### Booking System Date Range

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

### Financial Period Selector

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
