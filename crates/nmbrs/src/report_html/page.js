(() => {
  const tip = document.createElement("div");
  tip.className = "tip";
  tip.hidden = true;
  tip.setAttribute("role", "status");
  document.body.appendChild(tip);
  const show = (el) => {
    tip.textContent = "";
    const series = document.createElement("strong");
    series.textContent = el.dataset.s;
    const value = document.createElement("span");
    value.textContent = el.dataset.x + ": " + el.dataset.y;
    tip.append(series, value);
    tip.hidden = false;
    const at = el.getBoundingClientRect();
    const box = tip.getBoundingClientRect();
    const page = document.documentElement.clientWidth;
    let left = at.left + at.width / 2 - box.width / 2;
    left = Math.max(4, Math.min(left, page - box.width - 4));
    let top = at.top - box.height - 6;
    if (top < 4) top = at.bottom + 6;
    tip.style.left = left + window.scrollX + "px";
    tip.style.top = top + window.scrollY + "px";
  };
  const hide = () => { tip.hidden = true; };
  for (const el of document.querySelectorAll(".hits circle")) {
    el.addEventListener("pointerenter", () => show(el));
    el.addEventListener("pointerleave", hide);
    el.addEventListener("focus", () => show(el));
    el.addEventListener("blur", hide);
  }
})();
