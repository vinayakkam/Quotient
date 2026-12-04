// Small Markdown renderer for the agent's notes: headings, paragraphs, bullet and
// numbered lists, tables, **bold** and `code`. Builds DOM nodes with textContent only,
// so model output can never inject HTML.

function inline(parent: HTMLElement, text: string) {
  // Split on **bold** and `code`; everything else is plain text.
  const parts = text.split(/(\*\*[^*]+\*\*|`[^`]+`)/g);
  for (const part of parts) {
    if (!part) continue;
    if (part.startsWith("**") && part.endsWith("**") && part.length > 4) {
      const b = document.createElement("strong");
      b.textContent = part.slice(2, -2);
      parent.append(b);
    } else if (part.startsWith("`") && part.endsWith("`") && part.length > 2) {
      const c = document.createElement("code");
      c.textContent = part.slice(1, -1);
      parent.append(c);
    } else {
      parent.append(part);
    }
  }
}

function cells(row: string): string[] {
  return row.trim().replace(/^\|/, "").replace(/\|$/, "").split("|").map((c) => c.trim());
}

const isRule = (row: string) => /^\s*\|?\s*:?-{2,}:?\s*(\|\s*:?-{2,}:?\s*)*\|?\s*$/.test(row);

export function renderMarkdown(text: string): DocumentFragment {
  const out = document.createDocumentFragment();
  const lines = text.replace(/\r/g, "").split("\n");
  let i = 0;
  while (i < lines.length) {
    const line = lines[i];
    if (!line.trim()) {
      i++;
      continue;
    }
    const heading = line.match(/^(#{1,6})\s+(.*)$/);
    if (heading) {
      const h = document.createElement("h4");
      inline(h, heading[2]);
      out.append(h);
      i++;
      continue;
    }
    if (line.trim().startsWith("|")) {
      const rows: string[] = [];
      while (i < lines.length && lines[i].trim().startsWith("|")) rows.push(lines[i++]);
      const wrap = document.createElement("div");
      wrap.className = "table-wrap";
      const table = document.createElement("table");
      const body = rows.filter((r) => !isRule(r));
      body.forEach((r, n) => {
        const tr = document.createElement("tr");
        for (const c of cells(r)) {
          const td = document.createElement(n === 0 && rows.length > 1 && isRule(rows[1]) ? "th" : "td");
          inline(td, c);
          tr.append(td);
        }
        table.append(tr);
      });
      wrap.append(table);
      out.append(wrap);
      continue;
    }
    const bullet = /^\s*([-*•]|\d+[.)])\s+/;
    if (bullet.test(line)) {
      const ordered = /^\s*\d/.test(line);
      const list = document.createElement(ordered ? "ol" : "ul");
      while (i < lines.length && bullet.test(lines[i])) {
        const li = document.createElement("li");
        inline(li, lines[i].replace(bullet, ""));
        list.append(li);
        i++;
      }
      out.append(list);
      continue;
    }
    const p = document.createElement("p");
    const para: string[] = [];
    while (i < lines.length && lines[i].trim() && !lines[i].trim().startsWith("|") && !bullet.test(lines[i]) && !/^#{1,6}\s/.test(lines[i])) {
      para.push(lines[i].replace(/\s+$/, ""));
      i++;
    }
    para.forEach((t, n) => {
      if (n) p.append(document.createElement("br"));
      inline(p, t);
    });
    out.append(p);
  }
  return out;
}
