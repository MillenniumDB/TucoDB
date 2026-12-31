// The light that runs along an edge, as a layer of sigma's edges: so it follows any curve or loop.
// The attribute flow is where its head is: 1 at the source, 2 at the target, a little more while its tail
// arrives, and 0 for no light.

const TAIL = 0.45;
export const TRIP = 700;  // ms from one end to the other
export const LOOP = 1500; // and how often it leaves

/** The value of flow for a light that started age ms ago. */
export function flowAt(age) {
  const at = (age % LOOP) / TRIP;
  return at > 1 + TAIL ? 0 : 1 + Math.max(at, 0.001);
}

export const flowLayer = () => ({
  name: "flow",
  uniforms: [],
  attributes: [{ name: "a_flow", size: 1, type: WebGL2RenderingContext.FLOAT, source: "flow" }],
  glsl: `
vec4 layer_flow(EdgeContext ctx) {
  if (v_flow < 0.5) return vec4(0.0);
  float at = ctx.distanceFromSource / max(ctx.distanceFromSource + ctx.distanceToTarget, 0.00001);
  float behind = v_flow - 1.0 - at;
  float light = behind < 0.0 ? smoothstep(-0.05, 0.0, behind) : 1.0 - smoothstep(0.0, ${TAIL}, behind);
  return vec4(mix(v_color.rgb, vec3(1.0), 0.8), light * 0.9 * v_color.a);
}
`,
});
