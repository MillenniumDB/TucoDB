// Schema-backed autocomplete for the MQL editor. Suggests labels after `:` and property keys
// after `.`, falling back to both. Lightweight dropdown with keyboard navigation.

export interface SchemaSuggestions {
  labels: string[];
  keys: string[];
}

interface Item {
  text: string;
  kind: "label" | "key";
}

export function attachAutocomplete(
  textarea: HTMLTextAreaElement,
  getSchema: () => SchemaSuggestions,
): void {
  const dropdown = document.createElement("div");
  dropdown.className = "autocomplete";
  dropdown.style.display = "none";
  document.body.append(dropdown);

  let items: Item[] = [];
  let active = -1;
  let wordStart = 0;

  function hide(): void {
    dropdown.style.display = "none";
    items = [];
    active = -1;
  }

  function position(): void {
    const rect = textarea.getBoundingClientRect();
    dropdown.style.left = `${rect.left + window.scrollX}px`;
    dropdown.style.top = `${rect.bottom + window.scrollY + 2}px`;
    dropdown.style.width = `${Math.min(rect.width, 320)}px`;
  }

  function render(): void {
    dropdown.innerHTML = "";
    items.forEach((item, i) => {
      const row = document.createElement("div");
      row.className = `autocomplete-item${i === active ? " active" : ""}`;
      const name = document.createElement("span");
      name.textContent = item.text;
      const tag = document.createElement("span");
      tag.className = "autocomplete-kind";
      tag.textContent = item.kind;
      row.append(name, tag);
      row.addEventListener("mousedown", (evt) => {
        evt.preventDefault();
        accept(i);
      });
      dropdown.append(row);
    });
    dropdown.style.display = items.length ? "block" : "none";
  }

  function accept(index: number): void {
    const item = items[index];
    if (!item) return;
    const value = textarea.value;
    const caret = textarea.selectionStart;
    textarea.value = value.slice(0, wordStart) + item.text + value.slice(caret);
    const newCaret = wordStart + item.text.length;
    textarea.setSelectionRange(newCaret, newCaret);
    textarea.focus();
    hide();
  }

  function update(): void {
    const caret = textarea.selectionStart;
    const before = textarea.value.slice(0, caret);
    const match = /[A-Za-z_][A-Za-z_0-9]*$/.exec(before);
    if (!match) {
      hide();
      return;
    }
    const word = match[0];
    wordStart = caret - word.length;
    const preceding = before[wordStart - 1] ?? "";
    const schema = getSchema();
    let pool: Item[];
    if (preceding === ":") {
      pool = schema.labels.map((text) => ({ text, kind: "label" as const }));
    } else if (preceding === ".") {
      pool = schema.keys.map((text) => ({ text, kind: "key" as const }));
    } else {
      pool = [
        ...schema.labels.map((text) => ({ text, kind: "label" as const })),
        ...schema.keys.map((text) => ({ text, kind: "key" as const })),
      ];
    }
    const lower = word.toLowerCase();
    items = pool.filter((i) => i.text.toLowerCase().startsWith(lower)).slice(0, 8);
    active = items.length ? 0 : -1;
    position();
    render();
  }

  textarea.addEventListener("input", update);
  textarea.addEventListener("click", hide);
  textarea.addEventListener("blur", () => setTimeout(hide, 150));
  textarea.addEventListener("keydown", (evt) => {
    if (dropdown.style.display === "none" || items.length === 0) return;
    if (evt.key === "ArrowDown") {
      evt.preventDefault();
      active = (active + 1) % items.length;
      render();
    } else if (evt.key === "ArrowUp") {
      evt.preventDefault();
      active = (active - 1 + items.length) % items.length;
      render();
    } else if (evt.key === "Enter" || evt.key === "Tab") {
      evt.preventDefault();
      accept(active);
    } else if (evt.key === "Escape") {
      hide();
    }
  });
}