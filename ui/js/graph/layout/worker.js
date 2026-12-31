// Runs arrange() away from the page, which goes on working meanwhile.

import { arrange } from "./arrange.js";

addEventListener("message", ({ data }) => {
  arrange(data);
  postMessage({ x: data.x, y: data.y }, [data.x.buffer, data.y.buffer]);
});
