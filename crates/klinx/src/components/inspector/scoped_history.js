// WebKit can discard native undo when the full YAML mirror is updated. Each
// mounted textarea owns its history, so an old stage cannot edit a new binding.
((area) => {
  if (!area || area.dataset.history) return;
  area.dataset.history = "bound";
  const undo = [],
    redo = [];
  let previous,
    group,
    restoring = false;
  const snapshot = () => ({
    value: area.value,
    start: area.selectionStart,
    end: area.selectionEnd,
  });
  function push(stack, state) {
    stack.push(state);
    let units = 0;
    for (let i = stack.length - 1; i >= 0; i--) {
      units += stack[i].value.length;
      if (stack.length - i > 100 || units > 2_000_000) {
        stack.splice(0, i + 1);
        break;
      }
    }
  }
  function restore(forward) {
    const state = (forward ? redo : undo).pop();
    if (!state) return;
    push(forward ? undo : redo, snapshot());
    group = previous = undefined;
    area.value = state.value;
    area.setSelectionRange(state.start, state.end);
    restoring = true;
    try {
      // Use the same Rust generation and full-document guards as normal typing.
      area.dispatchEvent(new Event("input", { bubbles: true }));
    } finally {
      restoring = false;
    }
  }
  area.addEventListener("keydown", (event) => {
    if (event.isComposing || event.altKey || !(event.ctrlKey || event.metaKey))
      return;
    const key = event.key.toLowerCase();
    if (key !== "z" && key !== "y") return;
    event.preventDefault();
    event.stopPropagation();
    restore(event.shiftKey || key === "y");
  });
  area.addEventListener("beforeinput", (event) => {
    if (
      event.cancelable &&
      ["historyUndo", "historyRedo"].includes(event.inputType)
    ) {
      event.preventDefault();
      restore(event.inputType === "historyRedo");
      return;
    }
    previous = snapshot();
  });
  area.addEventListener("blur", () => {
    group = undefined;
  });
  area.addEventListener("input", (event) => {
    if (restoring || !previous) return;
    const before = previous;
    previous = undefined;
    if (before.value === area.value) return;
    const type = event.inputType;
    const now = performance.now();
    const join =
      group &&
      group.type === type &&
      ((event.isComposing && group.composing) ||
        ([
          "insertText",
          "deleteContentBackward",
          "deleteContentForward",
        ].includes(type) &&
          now - group.time < 750 &&
          before.start === before.end &&
          group.caret === before.start));
    if (!join) push(undo, before);
    redo.length = 0;
    group = {
      type,
      composing: event.isComposing,
      time: now,
      caret: area.selectionEnd,
    };
  });
})(document.getElementById("scoped-__GENERATION__"));
