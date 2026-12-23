// Ayudas que las pruebas usan dentro de la ventana. Buscan como lo haría una
// persona: por el texto visible o por el nombre accesible.
window.e2e ||= (() => {
  const clean = (s) => (s || "").replace(/\s+/g, " ").trim();
  const visible = (el) => {
    const r = el.getBoundingClientRect();
    return r.width > 0 && r.height > 0 && getComputedStyle(el).visibility !== "hidden";
  };
  // Con una ventana abierta, lo de atrás no se puede tocar.
  const scope = () => [...document.querySelectorAll("dialog[open]")].pop() || document.getElementById("main");
  const name = (el) => {
    const by = el.getAttribute("aria-labelledby");
    if (el.getAttribute("aria-label")) return clean(el.getAttribute("aria-label"));
    if (by) return clean(document.getElementById(by)?.textContent);
    if (el.labels?.length) return clean(el.labels[0].textContent);
    return clean(el.textContent);
  };
  const find = (selector, text, exact) => {
    const all = [...scope().querySelectorAll(selector)].filter(visible);
    return all.find((el) => name(el) === text) || (exact ? null : all.find((el) => name(el).includes(text)));
  };
  const need = (el, what) => {
    if (!el) throw new Error("no encontré " + what);
    return el;
  };
  const set = (el, value) => {
    const proto = Object.getPrototypeOf(el);
    Object.getOwnPropertyDescriptor(proto, "value").set.call(el, value);
    el.dispatchEvent(new Event("input", { bubbles: true }));
    el.dispatchEvent(new Event("change", { bubbles: true }));
  };
  const field = (label) => need(find("input, select, textarea", label), `el campo «${label}»`);
  return {
    text: () => clean(scope().innerText),
    click: (text, exact) => {
      const el = need(find("button, a, summary, [role=button], label", text, exact), `el botón «${text}»`);
      if (el.disabled) throw new Error(`el botón «${text}» está deshabilitado`);
      el.scrollIntoView({ block: "center" });
      el.focus();
      el.click();
    },
    has: (text) => !!find("button, a, summary, [role=button]", text),
    fill: (label, value) => set(field(label), value),
    choose: (label, option) => {
      const el = field(label);
      const o = need([...el.options].find((o) => clean(o.textContent) === option), `la opción «${option}»`);
      set(el, o.value);
    },
    check: (label, on) => {
      const el = field(label);
      if (el.checked !== on) el.click();
    },
    value: (label) => field(label).value,
  };
})();
