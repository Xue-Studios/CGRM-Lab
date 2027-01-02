// Runs inside the window and lists what a person would see as broken: text that is cut, covered, too small or too pale.
(() => {
  const problems = [];
  const root = document.querySelector("dialog[open]") || document.body;
  const seen = (el) => el.checkVisibility({ checkOpacity: true, checkVisibilityCSS: true });
  const name = (el) => `${el.tagName.toLowerCase()}${el.id ? `#${el.id}` : ""}${el.className?.trim ? `.${el.className.trim().split(/\s+/).join(".")}` : ""} "${(el.value || el.textContent || "").trim().slice(0, 40)}"`;
  const scroller = (el) => el.closest(".scroll, pre, .formula, nav, #sheets");
  const rgb = (c) => (c.match(/[\d.]+/g) || []).map(Number);
  const light = ([r, g, b]) => {
    const f = (v) => ((v /= 255) <= 0.03928 ? v / 12.92 : ((v + 0.055) / 1.055) ** 2.4);
    return 0.2126 * f(r) + 0.7152 * f(g) + 0.0722 * f(b);
  };
  const behind = (el) => {
    for (let e = el; e; e = e.parentElement) {
      const c = rgb(getComputedStyle(e).backgroundColor);
      if (c.length === 3 || c[3] === 1) return c;
    }
    return [255, 255, 255];
  };

  if (document.documentElement.scrollWidth > innerWidth + 1) problems.push(`the page is ${document.documentElement.scrollWidth} px wide in ${innerWidth}`);
  const page = document.scrollingElement;
  if (page.scrollHeight > innerHeight + 1 || page.scrollTop) problems.push(`the page scrolls: it is ${page.scrollHeight} px tall in ${innerHeight}, and is at ${page.scrollTop}`);
  const main = document.querySelector("#main");
  if (main.scrollWidth > main.clientWidth + 1) problems.push(`the sheet is ${main.scrollWidth} px wide in ${main.clientWidth}`);

  const frame = main.getBoundingClientRect();
  const edges = new Set([...main.querySelectorAll(":scope > .sheet")].map((e) => Math.round(e.getBoundingClientRect().left)));
  if (edges.size > 1) problems.push(`the questions of the sheet start at ${[...edges].join(" and ")} px`);
  for (const sheet of document.querySelectorAll(".sheet, .start")) {
    const r = sheet.getBoundingClientRect();
    const [left, right] = [r.left - frame.left, frame.left + main.clientWidth - r.right].map(Math.round);
    if (Math.abs(left - right) > 2) problems.push(`not in the center: ${left} px on the left and ${right} on the right of ${name(sheet)}`);
  }

  const groups = [...document.querySelectorAll(".examples > section")].map((e) => e.getBoundingClientRect());
  const different = (side) => new Set(groups.map((r) => Math.round(r[side]))).size;
  if (different("left") > 1 && different("top") > 1) problems.push("the columns of the start don't begin at the same height");

  const texts = [];
  for (const el of root.querySelectorAll("*")) {
    if (!seen(el) || el.closest(".katex, svg, option, datalist")) continue;
    const style = getComputedStyle(el);
    const own = [...el.childNodes].filter((n) => n.nodeType === 3 && n.textContent.trim());
    const field = el.matches("input:not([type=range],[type=checkbox],[type=radio]), textarea, select");
    if (!own.length && !field) continue;
    if (parseFloat(style.fontSize) < 14) problems.push(`small text, ${style.fontSize}: ${name(el)}`);
    const [a, b] = [light(rgb(style.color)), light(behind(el))].sort((x, y) => y - x);
    const ratio = (a + 0.05) / (b + 0.05);
    if (ratio < 4.5 && !el.disabled) problems.push(`contrast ${ratio.toFixed(1)}: ${name(el)}`);
    if (field) {
      // An address can be longer than any narrow window, and its field scrolls.
      if (el.scrollWidth > el.clientWidth + 1 && el.tagName === "INPUT" && el.id !== "address") problems.push(`cut field: ${name(el)}`);
      continue;
    }
    for (const node of own) {
      const range = document.createRange();
      range.selectNodeContents(node);
      for (const r of range.getClientRects()) {
        if (r.width < 1) continue;
        if (!scroller(el) && (r.right > innerWidth + 1 || r.left < -1)) problems.push(`outside the window: ${name(el)}`);
        const box = el.getBoundingClientRect();
        if (style.overflowY === "hidden" && r.bottom > box.bottom + 2) continue; // the lines that a summary leaves out
        if (r.right > box.right + 2 && style.display !== "inline" && !scroller(el)) problems.push(`outside its box: ${name(el)}`);
        // A long list of sheets or models scrolls inside its box: what is past its edges can't be seen.
        const list = el.closest("nav, .models")?.getBoundingClientRect();
        if (list && (r.top > list.bottom - 2 || r.bottom < list.top + 2)) continue;
        texts.push([r, el]);
      }
    }
  }
  texts.forEach(([a, x], i) => {
    for (const [b, y] of texts.slice(i + 1)) {
      if (x === y || x.contains(y) || y.contains(x)) continue;
      // The sheet goes on under the bar of the question, where it can't be seen.
      if (!main.contains(x) !== !main.contains(y)) continue;
      const w = Math.min(a.right, b.right) - Math.max(a.left, b.left);
      const height = Math.min(a.bottom, b.bottom) - Math.max(a.top, b.top);
      // Lines of a paragraph touch each other a little.
      if (w > 2 && height > 7) problems.push(`one on another: ${name(x)} and ${name(y)}`);
    }
  });
  return [...new Set(problems)];
})();
