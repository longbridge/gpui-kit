import { View, div } from "gpui-kit";
import { DockArea, dock_area, dock_content, v_flex } from "gpui-base";

class ResizePanel extends View {
  render() {
    return div().size_full();
  }
}

/** A left dock with a resize edge at its right, reporting its width and how
 * many layout changes it has seen. */
export default class DockResizeFixture extends View {
  init(_props, cx) {
    DockArea.register_panel("resize-files", ResizePanel);
    DockArea.register_panel("resize-main", ResizePanel);
    this.changes = 0;
    this.dock = DockArea.new("dock-resize-fixture", { version: 1 });
    this.dock.add_panel(cx.new(ResizePanel, {}), {
      name: "resize-files",
      placement: "left",
      size: 200,
    });
    this.dock.add_panel(cx.new(ResizePanel, {}), { name: "resize-main", placement: "center" });
    this.dock.on("layout_changed", (context) => {
      this.changes += 1;
      context.notify();
    });
  }

  render() {
    return v_flex()
      .size_full()
      .child(div().child(`Layout changes: ${this.changes}; left: ${this.dock.dock_size("left")}`))
      .child(
        dock_area(this.dock)
          .w_full()
          .h(400)
          .tab_bar((group) => div().id(`resize-tab-bar-${group.node}`).h(24).w_full())
          .dock((dock) =>
            div()
              .size_full()
              .relative()
              .child(dock_content().size_full())
              .child(
                div()
                  .id("resize-" + dock.placement)
                  .absolute()
                  .top(0)
                  .right(0)
                  .h_full()
                  .w(4)
                  .resize_dock(dock),
              ),
          ),
      );
  }
}
