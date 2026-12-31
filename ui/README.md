# TucoDB browser playground

The web UI of TucoDB: it works with the databases of TucoDB servers, and with databases it opens in the page itself through WebAssembly. `tucodb ui` and `tucodb serve --ui` serve it (`build.rs` embeds this folder in the binary); it also works as a static site. No framework, no bundler, no `npm install`: the browser loads the files here as they are.

Plan, decisions and milestones: [`docs/dev/ui_plan.md`](../docs/dev/ui_plan.md).

## Dev loop

From the repository root:

```bash
# Once, and again whenever the engine changes: build the WASM package and copy it into ui/vendor/tucodb.
node ui/scripts/vendor-wasm.mjs --build

# Serve ui/ and open the printed URL. Edit any file and reload.
node ui/scripts/serve.mjs
```

To work against a server, start it with `tucodb serve --cors-origin http://127.0.0.1:5173 ...` (the address `serve.mjs` prints) and connect to it from the page. `cargo build` picks up what is in `ui/` for `tucodb ui`.

Building the WASM package needs the toolchain listed in [`bindings/wasm/README.md`](../bindings/wasm/README.md#building-from-source). If `bindings/wasm` is already built, `node ui/scripts/vendor-wasm.mjs` copies it without rebuilding.

`serve.mjs --isolated` sends the COOP/COEP headers that let the engine cancel a query mid-flight. Leave it off to test what GitHub Pages users get.

The other third-party files (CodeMirror, sigma.js, dockview, fonts) are committed. CodeMirror and sigma.js are bundled with esbuild into one file each; the exports the UI may use are listed in `vendor.mjs`. To upgrade one, change its version in `ui/scripts/vendor.mjs`, run `node ui/scripts/vendor.mjs` (needs npm; add a folder name, like `sigma`, to redo only that one) and commit the result. sigma.js is loaded only when a graph tab opens.

## Layout

```
ui/
  index.html          page shell: rail, sidebar, tab area, settings drawer
  manifest.webmanifest  app name and icons, for installing the page as an app
  icons/              logo, favicon and app icons (PNG)
  samples/            sample databases (.qm), offered on Home and in the import drawer
  css/
    tokens.css        the theme: every colour, size and font, light and dark
    fonts.css         @font-face for the vendored fonts
    base.css          reset and page defaults
    components.css    buttons, menus, tabs, inputs, sections, empty states, toast
    layout.css        app grid, rail, sidebar, splitters, drawer, Home and Query views
    dock.css          dockview theme mapped to the tokens, and our tab look
  js/
    main.js           entry point
    actions.js        named commands shared by buttons, menus and shortcuts
    dom.js            h() and the component builders
    icons.js          Lucide icons
    settings.js       user settings and remembered sizes (localStorage)
    theme.js          system / light / dark
    edge-colors.js    the color and arrowhead of each edge type, in the Explorer and in paths
    tensor.js         a tensor as small bars, and the card with a bar for every number
    platform.js       key names in tooltips and menus (⌘ and ⌥ on a Mac)
    format.js         text for values, durations and update summaries
    dbs.js            every database, in the browser and on servers, and the current one
    servers.js        the servers this page is connected to
    files.js          accepted file types and their size limits
    history.js        query history (localStorage; repeats grouped with a run count)
    snippets.js       saved queries and their collections (localStorage)
    samples.js        the sample databases and their example queries
    conn/             the same interface for both kinds of database: local.js (the engine in a Web Worker; the only module that imports vendor/tucodb), saved.js (the databases saved in the browser, on top of local.js), build.js (makes one from a .qm, in an engine of its own), remote.js (a server, over HTTP), error.js
    editor/           CodeMirror setup and theme (editor.js), MQL highlighting and completions (mql.js)
    shell/            frame (rail, sidebar width), sidebar and its resizable sections (databases tree with each server and schema, history, snippets), server-dialog (connect to a server), dock and tab, tab-actions (moving between tabs, close and reopen), settings drawer, import (the drawer: where and what), import-names (its names and results), page-drop (files dropped anywhere), place (the places a database can be in, their icons and names), db-actions (save, download, take from another tab, delete), index-dialogs (create an index, in a tab, and delete one), dialog-parts (pieces these dialogs share), picker (a dropdown with icons), snippet-list with snippet-dialog, snippet-run (which database a snippet runs on) and collection-links (the database of a collection), samples (Home's cards), keys, shortcuts (their list), split
    graph/            the parts of a graph tab: source.js reads nodes and edges, graph.js holds what is in view and every way to change it (expand.js: what adds to it from the database, always from the nodes an expansion started at, with OFFSET to go on, counting.js: how many edges nodes have, read in the background in a large graph), stage.js shows it and has the pointer: sigma.js draws nodes and edges on the graphics card (renderer.js sets it up, looks.js says how each one looks), a second sigma over it has what the pointer or the selection brings out (front.js; focus.js says what), so the large one never changes for that, flow.js is the light that runs along edges, overlay.js writes the names, pointer.js and pick.js follow the pointer, places.js has the nodes go to their places, which layout/ finds in a worker (arrange.js: single neighbors and lines of nodes are set aside, the rest is spread by distance and refined with forces, and spot.js (a free place for nodes that nothing joins to the rest), hang.js puts what was set aside around it), and drag.js moves the neighbors of a dragged node; suggestions.js is the one list of what can be done next, which any part adds to with graph.suggest(); search-box.js is the search in the toolbar, search.js what it asks the database (the only MQL outside source.js) and joins.js what offers the missing edges after; glyph.js the circle of a node in lists; hold.js a button to hold; the legend, card (neighbors.js: the scrolling lists in it), toolbar, names panel and zoom each follow graph.on() on their own
    views/            one module per tab type (home.js, query.js, graph.js: puts the parts of js/graph/ together); inside query tabs: results.js (Results, Plan, Messages), result-set.js (one run: loads batches on demand, timeout), result-grid.js (filter, copying, export), tab-status.js (the tab's status bar: its database, and the exact rows, columns and time), grid.js (the virtual grid), grid-select.js (its selection), value-card.js (the full value of a cut-off cell), path-line.js and path-card.js (paths as metro lines, and their card), export.js (CSV), plan.js + plan-parse.js (the plan view, from the EXPLAIN text)
  vendor/
    codemirror/       CodeMirror 6 bundled into one ESM file, and its license
    dockview/         dockview-core ESM build, its CSS and license
    fonts/            Manrope and JetBrains Mono (woff2) and their licenses
    tipc/             decoder of the rows a server sends, generated from bindings/wasm by vendor-wasm.mjs, committed
    tucodb/           the WASM engine, generated and gitignored
  scripts/            vendor.mjs, vendor-wasm.mjs, serve.mjs
  tests/              Playwright smoke tests (M8)
```

To add a part to the graph tab, write `js/graph/<name>.js` exporting a function that takes `{ graph, stage, getDb, show }` and returns `{ el, dispose? }`, and add it to `PARTS` in `js/views/graph.js`; take it out of there to turn it off.

To add a tab type, write `js/views/<name>.js` exporting `create(params) -> { element, dispose? }` and add it to `VIEWS` in `js/shell/dock.js`.

## Rules

- Style with classes from `css/components.css`; take values from `css/tokens.css`, never raw colours or sizes.
- Build elements through `js/dom.js`. A new kind of widget goes there first.
- Keep files small: one module per panel or concern, around 300 lines at most.
- A dependency is one pinned file in `vendor/`, regenerated by a script in `scripts/`.
