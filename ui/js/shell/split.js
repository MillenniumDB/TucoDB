// Drag-to-resize splitter with snap-to-collapse.
//
//   splitter(handle, {
//     host,            element that gets the "dragging" class while dragging
//     size(event),     size in px the pointer position asks for
//     min, max,        clamp for that size
//     collapseBelow,   asking for less than this collapses (optional)
//     collapseAbove,   asking for more than this collapses (optional, a function of nothing)
//     openAbove,       when the drag starts collapsed, it opens once the size passes this (optional)
//     isCollapsed(),   whether it is collapsed now; a plain click then opens it (optional)
//     current(),       size before the drag; restored when a drag ends in a collapse
//     apply(size),     set the size
//     collapse(bool),  collapse or restore
//     reset(),         on double-click
//   })

const CLICK_SLOP = 3; // px the pointer may move and still count as a click

export function splitter(handle, opts) {
  handle.addEventListener("pointerdown", (e) => {
    if (e.button !== 0) return;
    e.preventDefault();
    handle.setPointerCapture(e.pointerId);
    opts.host.classList.add("dragging");
    const start = opts.current();
    const startedCollapsed = opts.isCollapsed?.() ?? false;
    const below = startedCollapsed && opts.openAbove != null ? opts.openAbove : opts.collapseBelow;
    let moved = false;

    const move = (ev) => {
      if (!moved && Math.hypot(ev.clientX - e.clientX, ev.clientY - e.clientY) < CLICK_SLOP) return;
      moved = true;
      const wanted = opts.size(ev);
      const tooSmall = below != null && wanted < below;
      const tooBig = opts.collapseAbove != null && wanted > opts.collapseAbove();
      if (tooSmall || tooBig) {
        opts.apply(start);
        opts.collapse(true);
        return;
      }
      opts.collapse(false);
      opts.apply(Math.round(Math.min(Math.max(wanted, opts.min), opts.max())));
    };
    const end = () => {
      opts.host.classList.remove("dragging");
      handle.removeEventListener("pointermove", move);
      handle.removeEventListener("lostpointercapture", end);
      if (!moved && startedCollapsed) opts.collapse(false);
    };
    handle.addEventListener("pointermove", move);
    handle.addEventListener("lostpointercapture", end);
  });
  handle.addEventListener("dblclick", () => opts.reset());
}
