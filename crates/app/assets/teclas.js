// Teclas de la lista de movimientos cuando el foco no está en una fila: las de
// cada fila las atiende la propia fila.
document.addEventListener("keydown", (e) => {
  if (e.metaKey || e.ctrlKey || e.altKey) return;
  const at = e.target instanceof Element ? e.target : document.body;
  const typing = at.closest("textarea, select, input:not([type=checkbox], [type=radio])");
  if (typing || document.querySelector('[role="dialog"], [role="alertdialog"]')) return;

  const rows = document.querySelectorAll('tr[id^="fila-"]');
  if (e.key === "/") {
    const search = document.querySelector("#buscar-movimientos input");
    if (!search) return;
    search.focus();
  } else if (e.key === "Escape") {
    document.querySelector(".bulk-bar__cancel")?.click();
  } else if (["ArrowDown", "ArrowUp", "j", "k"].includes(e.key) && !at.closest('tr[id^="fila-"]') && rows.length) {
    rows[0].focus();
  } else return;
  e.preventDefault();
});
