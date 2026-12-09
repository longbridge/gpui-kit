import { div, Background } from 'gpui-kit';
import { Button, Spinner, Empty, EmptyHeader, EmptyMedia } from 'gpui-component';
import { InputGroup, InputGroupAddon, InputGroupButton, InputGroupInput, TextareaState, EditorState } from 'gpui-component';

// @ts-expect-error Group sizing uses the standard control tiers.
new InputGroup('group').size('icon-small');
// @ts-expect-error Addons use logical inline/block alignment.
new InputGroupAddon('addon').align('left');
// @ts-expect-error Addon content uses one ordered child sequence.
new InputGroupAddon('addon').button(new InputGroupButton('action'));
// @ts-expect-error Icons use an asset path.
new InputGroupButton('button').icon(123);
// @ts-expect-error Buttons expose a closed set of variants.
new InputGroupButton('button').variant('custom');
// @ts-expect-error A single-line part requires InputState.
new InputGroupInput(TextareaState());
// @ts-expect-error An editor's tab size is a number of columns.
EditorState('x').set_tab_size('4');
// @ts-expect-error Soft wrap is switched with a boolean.
EditorState('x').set_soft_wrap('on');

// @ts-expect-error Buttons size through the standard control tiers, not icon variants.
new InputGroupButton('button').size('icon-small');

// @ts-expect-error Empty actions belong to its child controls.
new Empty().p(4).on_click(() => {});
// @ts-expect-error The header is an element, not plain text.
new Empty().header('No results');
// @ts-expect-error Named title slots take elements, not plain text.
new EmptyHeader().title('No results');
// @ts-expect-error EmptyMedia supports only default and icon variants.
new EmptyMedia().p(4).variant('avatar');

// @ts-expect-error A group is named with a string.
div().group(7);
// @ts-expect-error A group hover needs the function that declares its styles.
div().group_hover('row');
// @ts-expect-error A group hover takes the group's name first.
div().group_hover(style => style.p(2), 'row');

// @ts-expect-error Registered components reject undeclared click handlers.
new Spinner().on_click(() => {});
// @ts-expect-error Style calls must not expose a forbidden handler.
new Spinner().p(4).on_click(() => {});
// @ts-expect-error Nullary styles must not expose a forbidden handler.
new Spinner().flex().on_click(() => {});
// @ts-expect-error Child calls must preserve the component contract.
new Spinner().child('Loading').on_click(() => {});
// @ts-expect-error Children calls must preserve the component contract.
new Spinner().children([]).disabled(true);
// @ts-expect-error Conditional callbacks must preserve the component contract.
new Spinner().when(true, element => element.on_click(() => {}));
// @ts-expect-error Conditional results must preserve the component contract.
new Spinner().when(false, element => element).selected(true);
// @ts-expect-error Map callbacks must preserve the component contract.
new Spinner().map(element => element.on_click(() => {}));
// @ts-expect-error Map results must preserve the component contract.
new Spinner().map(element => element.p(2)).on_click(() => {});
// @ts-expect-error An adapter size is not a general length.
new Spinner().p(4).size(24);
// @ts-expect-error Invalid size names remain invalid after conditionals.
new Spinner().when(true, element => element).size('huge');
// @ts-expect-error General elements do not have TextView behaviors.
div().p(2).selectable();

// @ts-expect-error Native size remains a length, not an adapter size name.
div().size('small');

// @ts-expect-error Registered Spinner does not expose the native role behavior.
new Spinner().role('status');
// @ts-expect-error Styling must not restore the unsupported role behavior.
new Spinner().p(4).role('status');
// @ts-expect-error Registered Spinner does not expose native transitions.
new Spinner().transition('opacity', 120);
// @ts-expect-error Styling must not restore unsupported transitions.
new Spinner().p(4).transition('opacity', 120);

// @ts-expect-error A shadow list is an array, even for one shadow.
div().shadow({ y: 1, color: '#000' });
// @ts-expect-error Every shadow names its colour.
div().shadow([{ y: 1 }]);
// @ts-expect-error Shadow fields are CSS-like names, not GPUI's.
div().shadow([{ blur_radius: 2, color: '#000' }]);
// @ts-expect-error Only `bg` takes a Background; a border colour is a colour.
div().border_color(Background.solid('#000'));

// @ts-expect-error An accessible button name must be a string.
Button.new('action').p(2).accessibility_label(123);
// @ts-expect-error An accessible button name is required.
Button.new('action').accessibility_label();
