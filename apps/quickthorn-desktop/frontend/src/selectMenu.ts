/** WebKitGTK paints the native option popup outside the themed document.
 * Keep the real select focused and change its value only on confirmation. */
export function installSelectMenu(): () => void {
  if (!HTMLElement.prototype.showPopover) return () => {};
  const forcedColors = window.matchMedia("(forced-colors: active)");
  let open: { field: HTMLSelectElement; menu: HTMLElement; close: () => void } | undefined;

  function trigger(target: EventTarget | null) {
    if (target instanceof HTMLSelectElement && !forcedColors.matches &&
        target.matches(":enabled:not([multiple], [size])") && !target.querySelector("optgroup")) {
      return target;
    }
  }

  function show(field: HTMLSelectElement) {
    const options = Array.from(field.options).filter(option => !option.hidden);
    const enabled = options.filter(option => !option.disabled);
    if (!enabled.length) return;
    field.focus({ preventScroll: true });
    const menu = document.createElement("div");
    menu.id = "quickthorn-select-menu";
    menu.className = "select-menu";
    menu.popover = "manual";
    menu.setAttribute("role", "listbox");
    const labelledBy = field.getAttribute("aria-labelledby");
    const label = field.getAttribute("aria-label") || field.labels?.[0]?.firstChild?.textContent?.trim();
    if (labelledBy) menu.setAttribute("aria-labelledby", labelledBy);
    else if (label) menu.setAttribute("aria-label", label);
    const events = new AbortController();
    const { signal } = events;
    const changes = new MutationObserver(records => {
      if (!field.isConnected || records.some(record => field.contains(record.target))) close();
    });
    function close() {
      changes.disconnect();
      events.abort();
      menu.remove();
      field.removeAttribute("aria-expanded");
      field.removeAttribute("aria-controls");
      field.removeAttribute("aria-activedescendant");
      open = undefined;
    }
    function commit(option: HTMLOptionElement) {
      close();
      if (field.matches(":disabled") || option.disabled || option.selected || !field.contains(option)) return;
      field.selectedIndex = option.index;
      field.dispatchEvent(new Event("input", { bubbles: true }));
      field.dispatchEvent(new Event("change", { bubbles: true }));
    }

    let current = enabled.find(option => option.selected) ?? enabled[0]!;
    const rows = new Map<HTMLOptionElement, HTMLElement>();
    function highlight(option: HTMLOptionElement, reveal = true) {
      rows.get(current)?.removeAttribute("data-active");
      current = option;
      const row = rows.get(option)!;
      row.setAttribute("data-active", "");
      field.setAttribute("aria-activedescendant", row.id);
      if (reveal) row.scrollIntoView({ block: "nearest" });
    }
    for (const option of options) {
      const row = document.createElement("div");
      row.id = menu.id + "-" + option.index;
      row.setAttribute("role", "option");
      row.setAttribute("aria-selected", String(option.selected));
      row.textContent = option.label;
      if (option.disabled) {
        row.setAttribute("aria-disabled", "true");
      } else {
        row.onpointermove = () => { if (option !== current) highlight(option, false); };
        row.onclick = () => commit(option);
      }
      rows.set(option, row);
      menu.append(row);
    }

    // A modal dialog makes elements outside it inert, even in the top layer.
    (field.closest("dialog") ?? document.body).append(menu);
    field.setAttribute("aria-expanded", "true");
    field.setAttribute("aria-controls", menu.id);
    open = { field, menu, close };
    const rect = field.getBoundingClientRect();
    const gap = 4;
    const inset = 8;
    const below = innerHeight - rect.bottom - gap - inset;
    const above = rect.top - gap - inset;
    menu.style.minWidth = Math.min(rect.width, innerWidth - 2 * inset) + "px";
    menu.showPopover();
    const up = menu.offsetHeight > below && above > below;
    menu.style.maxHeight = Math.min(menu.offsetHeight, up ? above : below) + "px";
    menu.style.top = (up ? rect.top - gap - menu.offsetHeight : rect.bottom + gap) + "px";
    menu.style.left = Math.max(inset, Math.min(rect.left, innerWidth - menu.offsetWidth - inset)) + "px";
    highlight(current);

    let prefix = "";
    let lastTyped = 0;
    function navigate(event: KeyboardEvent) {
      const index = enabled.indexOf(current);
      if (event.key === "Tab" || event.target !== field) { close(); return; }
      event.preventDefault();
      event.stopPropagation();
      switch (event.key) {
        case "Escape": case "F4": close(); break;
        case "Enter": case " ": commit(current); break;
        case "Home": highlight(enabled[0]!); break;
        case "End": highlight(enabled[enabled.length - 1]!); break;
        case "PageUp": case "PageDown": {
          const count = Math.max(1, Math.floor(menu.clientHeight / rows.get(current)!.offsetHeight));
          const next = index + (event.key === "PageUp" ? -count : count);
          highlight(enabled[Math.max(0, Math.min(next, enabled.length - 1))]!);
          break;
        }
        case "ArrowUp": if (event.altKey) close(); else highlight(enabled[index - 1] ?? current); break;
        case "ArrowDown": highlight(enabled[index + 1] ?? current); break;
        default: {
          if (event.key.length !== 1 || event.ctrlKey || event.metaKey || event.altKey) return;
          const key = event.key.toLocaleLowerCase();
          prefix = event.timeStamp - lastTyped < 700 && prefix !== key ? prefix + key : key;
          lastTyped = event.timeStamp;
          const start = index + (prefix.length === 1 ? 1 : 0);
          const match = [...enabled.slice(start), ...enabled.slice(0, start)]
            .find(option => option.label.toLocaleLowerCase().startsWith(prefix));
          if (match) highlight(match);
        }
      }
    }

    menu.onmousedown = event => event.preventDefault();
    field.addEventListener("blur", close, { signal });
    window.addEventListener("blur", close, { signal });
    window.addEventListener("resize", close, { signal });
    document.addEventListener("keydown", navigate, { capture: true, signal });
    document.addEventListener("scroll", event => {
      if (event.target !== menu) close();
    }, { capture: true, signal });
    // A rerender can detach the field without firing blur.
    changes.observe(document.body, { childList: true, subtree: true });
    changes.observe(field, { childList: true, subtree: true, characterData: true, attributes: true,
      attributeFilter: ["disabled", "hidden", "label", "value"] });
  }

  function press(event: MouseEvent) {
    if (open?.menu.contains(event.target as Node)) return;
    const field = trigger(event.target);
    const same = open?.field === field;
    open?.close();
    if (!field || event.button !== 0 || event.defaultPrevented) return;
    event.preventDefault();
    if (!same) show(field);
  }
  function key(event: KeyboardEvent) {
    if (open || event.defaultPrevented || event.ctrlKey || event.metaKey) return;
    if (event.altKey && event.key !== "ArrowDown") return;
    const field = trigger(event.target);
    if (!field || ![" ", "Enter", "F4", "ArrowDown", "ArrowUp"].includes(event.key)) return;
    event.preventDefault();
    event.stopPropagation();
    show(field);
  }

  document.addEventListener("mousedown", press, true);
  document.addEventListener("keydown", key, true);
  return () => {
    open?.close();
    document.removeEventListener("mousedown", press, true);
    document.removeEventListener("keydown", key, true);
  };
}
