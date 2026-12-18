// Named commands shared by buttons, menus and keyboard shortcuts, so each is defined once.
//   register("newQuery", () => ...);   run("newQuery");

const actions = new Map();

export function register(name, fn) {
  actions.set(name, fn);
}

export function run(name, ...args) {
  const fn = actions.get(name);
  if (!fn) throw new Error(`Unknown action: ${name}`);
  return fn(...args);
}
