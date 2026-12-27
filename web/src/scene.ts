// Draws solids of light with WebGL 2 and no library, and moves them from what
// they were to what they are. It knows nothing about pipelines: `solids.ts`
// says what stands where, and `orbit.ts` from where it is seen.
import type { Point } from "./layout";
import { MIDDLE, axes, between, onScreen } from "./orbit";
import type { Camera } from "./orbit";
import type { Solid } from "./solids";

/** Records on their way from the top of one block to that of another, or away. */
export type Flight = {
  from: Ledge;
  to?: Ledge;
  /** The block they come to, which grows when they are there. */
  into?: string;
  tone: number;
  toTone: number;
  /** In seconds: when it begins, how long one piece takes, and how much later the last one starts. */
  at: number;
  takes: number;
  spread: number;
  /** Pieces along each side. */
  pieces: number;
  height: number;
};
/** The middle of the top of a block, and its size. */
export type Ledge = { x: number; y: number; z: number; long: number; wide: number };
export type Colours = { ground: number[]; hot: number[]; tones: number[][] };
export type Scene = ReturnType<typeof scene>;

const KIND = { block: 0, stream: 0, frame: 1, broken: 3, failed: 4, held: 5 };
const MOVES = ["x0", "x1", "z0", "z1", "y0", "y1", "h0", "h1", "width"] as const;
/** How bright records are that were not chosen. */
const FAINT = 0.2;
const GLOW = 0.5;
/** Dots are about this far apart, or closer. */
const DOT = 0.1;
const FLOOR = { width: 1024, height: 256 };
const FLOATS = 16;

const SHARED = `#version 300 es
precision highp float; precision highp int;
uniform vec3 uRight, uUp, uEye, uMiddle; uniform vec2 uView, uOffset; uniform vec4 uFloor; uniform float uZoom; uniform int uMode;
vec4 project(vec3 p) {
  vec3 d = p - uMiddle;
  vec2 at = vec2(uOffset.x + dot(d, uRight) * uZoom, uOffset.y - dot(d, uUp) * uZoom);
  return vec4(at.x / uView.x * 2. - 1., 1. - at.y / uView.y * 2., -dot(d, uEye) / 400., 1.);
}
`;
// One bar with rounded edges is bent and sized for each solid.
// uMode 0 is the picture, 1 the number of each solid for finding what is under the pointer, 2 their light on the floor.
const BAR = `${SHARED}
layout(location=0) in vec4 aPlace;  // along, corner across, corner up, cap
layout(location=1) in vec2 aRound;
layout(location=2) in vec4 iAcross; // x0 x1 z0 z1
layout(location=3) in vec4 iUp;     // y0 y1 h0 h1
layout(location=4) in vec4 iLook;   // tone, light, glow, number
layout(location=5) in vec4 iSize;   // width, height of the whole step, kind, 1 for a stream
out vec3 vPlace, vNormal; out vec2 vSide; flat out vec4 vLook, vSize;
void main() {
  float t = aPlace.x, e = t * t * t * (t * (t * 6. - 15.) + 10.), de = 30. * t * t * (t - 1.) * (t - 1.);
  float x = mix(iAcross.x, iAcross.y, t), z = mix(iAcross.z, iAcross.w, e), y = mix(iUp.x, iUp.y, e), h = max(mix(iUp.z, iUp.w, e), .0001);
  vec3 T = normalize(vec3(iAcross.y - iAcross.x, 0., (iAcross.w - iAcross.z) * de)), S = vec3(-T.z, 0., T.x);
  float r = min(.035, h * .5), w = iSize.x * .5;
  vec2 q = vec2(aPlace.y * (w - r) + aRound.x * r, h * .5 + aPlace.z * (h * .5 - r) + aRound.y * r);
  vNormal = S * aRound.x + vec3(0., aRound.y, 0.);
  if (aPlace.w != 0.) { vNormal = normalize(T * aPlace.w); if (abs(aPlace.w) > 1.5) q = vec2(0., h * .5); }
  vPlace = vec3(x, y, z) + S * q.x + vec3(0., q.y, 0.); vSide = vec2(q.x / w, q.y / h); vLook = iLook; vSize = iSize;
  if (uMode == 2) gl_Position = vec4((vPlace.x - uFloor.x) / uFloor.z * 2. - 1., (vPlace.z - uFloor.y) / uFloor.w * 2. - 1., 0., 1.);
  else gl_Position = project(vPlace);
}`;
const LIGHT = `${SHARED}
in vec3 vPlace, vNormal; in vec2 vSide; flat in vec4 vLook, vSize; out vec4 o;
uniform vec3 uTones[11]; uniform vec3 uHot; uniform float uRow, uDot;
float hash(vec3 p) { p = fract(p * .3183 + .1); p *= 17.; return fract(p.x * p.y * p.z * (p.x + p.y + p.z)); }
void main() {
  int tone = int(vLook.x + .5); bool frame = vSize.z > .5, stream = vSize.w > .5;
  if (uMode == 1) { if (frame && vSize.z < 2.5) discard; float id = vLook.w; o = vec4(mod(id, 256.) / 255., floor(id / 256.) / 255., 0., 1.); return; }
  vec3 c = uTones[tone], n = normalize(vNormal); float lit = vLook.y;
  if (uMode == 2) { if (frame) discard; o = vec4(c * lit, 1.) * .5; return; }
  float top = smoothstep(.5, .95, n.y);
  vec2 px = vec2(length(vec2(dFdx(vSide.x), dFdy(vSide.x))), length(vec2(dFdx(vSide.y), dFdy(vSide.y))));
  vec2 edge = (1. - abs(vSide * vec2(1., 2.) - vec2(0., 1.))) / max(px * vec2(1., 2.), 1e-5);
  float line = 1. - smoothstep(.9, 2.2, top > .5 ? edge.x : edge.y);
  // Broken lines where nothing is known to have happened.
  bool broken = vSize.z > 2.5 && vSize.z < 3.5;
  if (broken) line *= .3 + 1.3 * step(.5, fract((vPlace.x + vPlace.y + vPlace.z) * 5.));
  // Hollow, but bright: records that are held back with one that failed.
  if (vSize.z > 4.5) { float h = line * 2.2 + .16 + top * .16 + vLook.z * .25; o = vec4(c * h * lit, clamp(.3 + line * .7, 0., 1.) * mix(.3, 1., lit)); return; }
  if (frame) { bool failed = vSize.z > 3.5; float f = (line * (failed ? 1.6 : broken ? .8 : .34) + (failed ? .12 : .012) + top * .02) * lit + line * vLook.z * .5; o = vec4(c * f, f * .5); return; }
  float a = .5; vec3 light;
  // With few records each is a layer of its own, with several rows of dots.
  float between = uRow > uDot * 1.5 && top < .5 ? 1. - smoothstep(.012, .012 + fwidth(vPlace.y) * 1.5, abs(fract(vPlace.y / uRow + .5) - .5) * uRow) : 0.;
  if (stream) {
    // Between two steps the light only passes: long quiet lines, and no dots.
    float s = vPlace.y / uDot, aa = clamp(fwidth(s) * 1.2, 0., 1.), beam = mix(1. - smoothstep(.10, .24, abs(fract(s) - .5)), .4, aa);
    light = c * (.05 + beam * .26 * (1. - top) + top * .13 + line * .34);
  } else {
    // A row of dots for so many records.
    vec2 g = (top > .5 ? vPlace.xz : vec2(abs(n.x) > .7 ? vPlace.z : vPlace.x, vPlace.y)) / uDot, q = fract(g) - .5;
    float k = hash(vec3(floor(g), top)), aa = fwidth(g.y) + fwidth(g.x) * .5;
    float dots = mix(1. - smoothstep(.30 - aa * .4, .30 + aa * .4, length(q)), .28, smoothstep(.5, 1.1, aa));
    light = c * (.055 + dots * (.38 + .5 * k + top * .3) + line * 1.02 - top * .06);
    // Darker at the foot, so that a top stands out against the step behind it.
    light *= mix(.42, 1.08, smoothstep(0., .9, vPlace.y / vSize.y)); a = .62 + top * .1;
  }
  // What went wrong is solid, so that a few records are not lost among many.
  if (tone >= 8) { light = c * (.62 + top * .3 + line * .35); a = .95; }
  light *= 1. - between * .85;
  light += c * vLook.z * .32 + uHot * (vLook.z * line * .5);
  o = vec4(light * lit, a * mix(.25, 1., lit));
}`;
// The copy that is blurred into the glow needs the light only, not the dots.
const HALO = `${SHARED}
in vec3 vPlace, vNormal; in vec2 vSide; flat in vec4 vLook, vSize; out vec4 o; uniform vec3 uTones[11];
void main() {
  int tone = int(vLook.x + .5); if (vSize.z > .5) { if (vSize.z < 2.5) discard; o = vec4(uTones[tone] * (vSize.z > 4.5 ? .16 : .06) * vLook.y, .03); return; }
  float top = smoothstep(.5, .95, normalize(vNormal).y);
  float k = vSize.w > .5 ? .09 + top * .1 : (.22 + top * .22) * mix(.42, 1.08, smoothstep(0., .9, vPlace.y / vSize.y));
  if (tone >= 8) k = .68;
  o = vec4(uTones[tone] * (k + vLook.z * .4) * vLook.y, (tone >= 8 ? .95 : .6) * mix(.25, 1., vLook.y));
}`;
const GROUND = `${SHARED}
layout(location=0) in vec2 aCorner; out vec2 vAt;
void main() { vAt = aCorner; gl_Position = project(vec3(uFloor.x + aCorner.x * uFloor.z, 0., uFloor.y + aCorner.y * uFloor.w)); gl_Position.z = .9; }`;
const SHINE = `${SHARED}
in vec2 vAt; out vec4 o; uniform sampler2D uPicture; void main() { o = vec4(texture(uPicture, vAt).rgb * .4, 0.); }`;
const WHOLE = `#version 300 es
layout(location=0) in vec2 aCorner; out vec2 vAt; void main() { vAt = aCorner; gl_Position = vec4(aCorner * 2. - 1., 0., 1.); }`;
const BLUR = `#version 300 es
precision highp float; in vec2 vAt; out vec4 o; uniform sampler2D uPicture; uniform vec2 uStep; uniform float uStrength;
void main() { vec3 s = vec3(0.); float w = 0.; for (int i = -3; i <= 3; i++) { float k = exp(-float(i * i) / 3.5); s += texture(uPicture, vAt + uStep * float(i) * 2.).rgb * k; w += k; } o = vec4(s / w * uStrength, 0.); }`;

/** A solid as it is drawn now, on its way to what it should be. */
type Now = Solid & { lit: number; glow: number; wait: number; far: number };
type Target = { picture: WebGLTexture; buffer: WebGLFramebuffer; depth?: WebGLRenderbuffer; width: number; height: number };
type Program = { program: WebGLProgram; at: (name: string) => WebGLUniformLocation | null };

const smooth = (t: number) => t * t * (3 - 2 * t);
const ease = (t: number) => (t < 0.5 ? 4 * t ** 3 : 1 - (2 - 2 * t) ** 3 / 2);
/** The same for the same piece in every picture. */
const chance = (i: number, k: number) => {
  const x = Math.sin(i * 12.99 + k * 78.2) * 43758.5;
  return x - Math.floor(x);
};

function build(gl: WebGL2RenderingContext, vertex: string, fragment: string): Program {
  const program = gl.createProgram();
  for (const [kind, source] of [[gl.VERTEX_SHADER, vertex], [gl.FRAGMENT_SHADER, fragment]] as const) {
    const shader = gl.createShader(kind)!;
    gl.shaderSource(shader, source);
    gl.compileShader(shader);
    gl.attachShader(program, shader);
    gl.deleteShader(shader);
  }
  gl.linkProgram(program);
  if (!gl.getProgramParameter(program, gl.LINK_STATUS) && !gl.isContextLost()) throw new Error(gl.getProgramInfoLog(program) ?? "The view could not be drawn.");
  const places = new Map<string, WebGLUniformLocation | null>();
  return {
    program,
    at: (name) => {
      if (!places.has(name)) places.set(name, gl.getUniformLocation(program, name));
      return places.get(name)!;
    },
  };
}

/** The corners of a bar in `parts` lengths, and the triangles between them. */
function bar(parts: number) {
  const ring = [[1, 1, 0], [-1, 1, 90], [-1, -1, 180], [1, -1, 270]].flatMap(([y, z, from]) => [0, 90].map((a) => [y, z, Math.cos(((from + a) * Math.PI) / 180), Math.sin(((from + a) * Math.PI) / 180)]));
  const n = ring.length;
  const corners: number[] = [];
  const faces: number[] = [];
  for (let i = 0; i <= parts; i++) for (const [y, z, a, b] of ring) corners.push(i / parts, y, z, 0, a, b);
  for (let i = 0; i < parts; i++)
    for (let j = 0; j < n; j++) {
      const [a, b] = [i * n + j, i * n + ((j + 1) % n)];
      faces.push(a, b, a + n, b, b + n, a + n);
    }
  for (const [t, side] of [[0, -1], [1, 1]]) {
    const middle = corners.length / 6;
    corners.push(t, 0, 0, side * 2, 0, 0);
    for (const [y, z, a, b] of ring) corners.push(t, y, z, side, a, b);
    for (let j = 0; j < n; j++) {
      const [a, b] = [middle + 1 + j, middle + 1 + ((j + 1) % n)];
      faces.push(middle, ...(side < 0 ? [b, a] : [a, b]));
    }
  }
  return { corners: new Float32Array(corners), faces: new Uint16Array(faces) };
}

/** What the camera does by itself. */
export type Trip = "none" | "under way" | "over";

/** `drawn` is called after each picture. */
export function scene(canvas: HTMLCanvasElement, colours: Colours, calm: () => boolean, drawn: (trip: Trip) => void) {
  const wish = { antialias: true, alpha: false, powerPreference: "low-power" } as const;
  const chip = canvas.getContext("webgl2", { ...wish, failIfMajorPerformanceCaveat: true });
  // Without a graphics chip the processor draws, which takes far longer. Then it gets a coarser picture.
  const gl = chip ?? canvas.getContext("webgl2", { ...wish, antialias: false });
  if (!gl) return;
  const picture = build(gl, BAR, LIGHT);
  const halo = build(gl, BAR, HALO);
  const ground = build(gl, GROUND, SHINE);
  const blur = build(gl, WHOLE, BLUR);

  const data = (kind: number, values: AllowSharedBufferSource) => {
    const buffer = gl.createBuffer();
    gl.bindBuffer(kind, buffer);
    gl.bufferData(kind, values, gl.STATIC_DRAW);
    return buffer;
  };
  const input = (at: number, size: number, stride: number, offset: number, each = 0) => {
    gl.enableVertexAttribArray(at);
    gl.vertexAttribPointer(at, size, gl.FLOAT, false, stride * 4, offset * 4);
    gl.vertexAttribDivisor(at, each);
  };
  const each = gl.createBuffer();
  // The coarse one is enough for the glow, the floor and very long pipelines.
  const [fine, coarse] = [20, 8].map((parts) => {
    const { corners, faces } = bar(parts);
    const array = gl.createVertexArray();
    gl.bindVertexArray(array);
    data(gl.ARRAY_BUFFER, corners);
    input(0, 4, 6, 0);
    input(1, 2, 6, 4);
    data(gl.ELEMENT_ARRAY_BUFFER, faces);
    gl.bindBuffer(gl.ARRAY_BUFFER, each);
    for (let i = 0; i < 4; i++) input(2 + i, 4, FLOATS, i * 4, 1);
    return { array, count: faces.length };
  });
  const square = gl.createVertexArray();
  gl.bindVertexArray(square);
  data(gl.ARRAY_BUFFER, new Float32Array([0, 0, 1, 0, 0, 1, 1, 1]));
  input(0, 2, 2, 0);

  const target = (width: number, height: number, deep: boolean): Target => {
    const t: Target = { picture: gl.createTexture(), buffer: gl.createFramebuffer(), width, height };
    gl.bindTexture(gl.TEXTURE_2D, t.picture);
    gl.texImage2D(gl.TEXTURE_2D, 0, gl.RGBA8, width, height, 0, gl.RGBA, gl.UNSIGNED_BYTE, null);
    for (const [name, value] of [[gl.TEXTURE_MIN_FILTER, gl.LINEAR], [gl.TEXTURE_MAG_FILTER, gl.LINEAR], [gl.TEXTURE_WRAP_S, gl.CLAMP_TO_EDGE], [gl.TEXTURE_WRAP_T, gl.CLAMP_TO_EDGE]]) gl.texParameteri(gl.TEXTURE_2D, name, value);
    gl.bindFramebuffer(gl.FRAMEBUFFER, t.buffer);
    gl.framebufferTexture2D(gl.FRAMEBUFFER, gl.COLOR_ATTACHMENT0, gl.TEXTURE_2D, t.picture, 0);
    if (deep) {
      t.depth = gl.createRenderbuffer();
      gl.bindRenderbuffer(gl.RENDERBUFFER, t.depth);
      gl.renderbufferStorage(gl.RENDERBUFFER, gl.DEPTH_COMPONENT16, width, height);
      gl.framebufferRenderbuffer(gl.FRAMEBUFFER, gl.DEPTH_ATTACHMENT, gl.RENDERBUFFER, t.depth);
    }
    gl.bindFramebuffer(gl.FRAMEBUFFER, null);
    return t;
  };
  const drop = (t?: Target) => {
    if (!t) return;
    gl.deleteTexture(t.picture);
    gl.deleteFramebuffer(t.buffer);
    if (t.depth) gl.deleteRenderbuffer(t.depth);
  };
  const lit = [target(FLOOR.width, FLOOR.height, false), target(FLOOR.width, FLOOR.height, false)];
  let glow: Target[] = [];
  let found: Target | undefined;

  let [width, height, ratio, most] = [0, 0, 1, chip ? 1.75 : 1];
  let cam: Camera = { x: 0, z: 0, zoom: 50, around: 0, tilt: 1, left: 0, top: 0 };
  let list: Solid[] = [];
  /** Solids that are no longer wanted, on their way to nothing. */
  let leaving: Solid[] = [];
  const now = new Map<string, Now>();
  let row = 1;
  let area = [0, 0, 1, 1];
  let hot: ((s: Solid) => boolean) | undefined;
  let dim = 1;
  let travel: { from: Camera; to: Camera; t: number; takes: number } | undefined;
  let trip: Trip = "none";
  let flight: { t: number; all: Flight[]; landed: Set<Flight>; ends: number } | undefined;
  let order: Now[] = [];
  let store = new Float32Array(FLOATS * 256);
  let [asked, last, before, slow] = [0, 0, 0, 0];
  let [dirty, dark] = [true, true];

  const wake = () => {
    if (asked) return;
    last = 0;
    asked = requestAnimationFrame(tick);
  };
  const redraw = () => {
    dirty = true;
    wake();
  };

  /** The pieces of records that are in the air. */
  function riders(all: Now[]) {
    const { t: time, all: flights } = flight!;
    for (const [i, f] of flights.entries())
      for (let k = 0; k < f.pieces ** 2; k++) {
        const t = Math.max(0, Math.min(1, (time - f.at - chance(i, k) * f.spread) / f.takes));
        if (t >= 1 || time < f.at - 0.3) continue;
        const [column, line] = [((k % f.pieces) + 0.5) / f.pieces - 0.5, (Math.floor(k / f.pieces) + 0.5) / f.pieces - 0.5];
        const [e, up] = [smooth(t), Math.sin(Math.PI * t)];
        const on = (l: Ledge) => ({ ...l, x: l.x + column * l.long, z: l.z + line * l.wide });
        const a = on(f.from);
        const b = f.to ? on(f.to) : { ...a, y: a.y + 0.9 };
        const mix = (key: keyof Ledge) => a[key] + (b[key] - a[key]) * e;
        const left = (f.to ? 1 : 1 - e) * (1.02 - 0.3 * up);
        const [long, wide, high] = [(mix("long") / f.pieces) * left, (mix("wide") / f.pieces) * left, f.height * (f.to ? 1 : 1 - e) + 0.004];
        const [x, y, z] = [mix("x"), mix("y") + up * 0.9 + 0.006, mix("z")];
        all.push({ key: "", step: "", tone: t < 0.5 ? f.tone : f.toTone, look: "block", x0: x - long / 2, x1: x + long / 2, z0: z, z1: z, y0: y, y1: y, h0: high, h1: high, width: wide, tall: 0.01, lit: 1, glow: 1 - 0.4 * e, wait: 0, far: 0 });
      }
  }

  function upload() {
    const { eye } = axes(cam);
    const all: Now[] = [];
    for (const s of [...list, ...leaving]) {
      const m = now.get(s.key)!;
      if (m.h0 > 0.0005 || m.h1 > 0.0005) all.push(m);
    }
    if (flight) riders(all);
    // From the back to the front. Frames come last, or they would hide what stands in them.
    for (const m of all) m.far = (KIND[m.look] ? 1e4 : 0) + ((m.x0 + m.x1) * eye[0] + (m.y0 + m.y1 + m.h0) * eye[1] + (m.z0 + m.z1) * eye[2]) / 2;
    order = all.sort((a, b) => a.far - b.far);
    if (store.length < order.length * FLOATS) store = new Float32Array(order.length * FLOATS * 2);
    let k = 0;
    for (const [i, m] of order.entries()) {
      const seam = KIND[m.look] ? 0 : Math.min(0.012, m.h0 * 0.2);
      for (const v of [m.x0, m.x1, m.z0, m.z1, m.y0, m.y1, m.h0 - seam, m.h1 - seam, m.tone, m.lit, m.glow, i + 1, m.width, m.tall, KIND[m.look], m.look === "stream" ? 1 : 0]) store[k++] = v;
    }
    gl!.bindBuffer(gl!.ARRAY_BUFFER, each);
    gl!.bufferData(gl!.ARRAY_BUFFER, store.subarray(0, k), gl!.DYNAMIC_DRAW);
  }

  const into = (t?: Target) => {
    gl.bindFramebuffer(gl.FRAMEBUFFER, t?.buffer ?? null);
    gl.viewport(0, 0, t?.width ?? canvas.width, t?.height ?? canvas.height);
  };
  function use({ program, at }: Program, t: { width: number; height: number }, scale: number) {
    const { right, up, eye } = axes(cam);
    gl!.useProgram(program);
    gl!.uniform3fv(at("uRight"), right);
    gl!.uniform3fv(at("uUp"), up);
    gl!.uniform3fv(at("uEye"), eye);
    gl!.uniform3f(at("uMiddle"), cam.x, MIDDLE, cam.z);
    gl!.uniform2f(at("uView"), t.width, t.height);
    gl!.uniform2f(at("uOffset"), cam.left * scale, cam.top * scale);
    gl!.uniform1f(at("uZoom"), cam.zoom * scale);
    gl!.uniform4fv(at("uFloor"), area);
  }
  function bars(p: Program, mode: number, t: { width: number; height: number }, scale: number) {
    use(p, t, scale);
    gl!.uniform1i(p.at("uMode"), mode);
    gl!.uniform1f(p.at("uRow"), row);
    gl!.uniform1f(p.at("uDot"), row / Math.max(1, Math.round(row / DOT)));
    gl!.uniform3fv(p.at("uTones"), colours.tones.flat());
    gl!.uniform3fv(p.at("uHot"), colours.hot);
    const { array, count } = mode || p === halo || order.length > 320 ? coarse : fine;
    gl!.bindVertexArray(array);
    gl!.drawElementsInstanced(gl!.TRIANGLES, count, gl!.UNSIGNED_SHORT, 0, order.length);
  }
  const copy = (from: Target, x: number, y: number, strength: number) => {
    gl.useProgram(blur.program);
    gl.bindTexture(gl.TEXTURE_2D, from.picture);
    gl.uniform2f(blur.at("uStep"), x, y);
    gl.uniform1f(blur.at("uStrength"), strength);
    gl.bindVertexArray(square);
    gl.drawArrays(gl.TRIANGLE_STRIP, 0, 4);
  };
  function solids(p: Program, t: Target | undefined, scale: number) {
    const size = t ?? canvas;
    into(t);
    const [r, g, b] = t ? [0, 0, 0] : colours.ground;
    gl!.clearColor(r, g, b, 1);
    gl!.clear(gl!.COLOR_BUFFER_BIT | gl!.DEPTH_BUFFER_BIT);
    gl!.enable(gl!.BLEND);
    if (!t) {
      gl!.disable(gl!.DEPTH_TEST);
      gl!.blendFunc(gl!.ONE, gl!.ONE);
      use(ground, size, scale);
      gl!.bindTexture(gl!.TEXTURE_2D, lit[0].picture);
      gl!.bindVertexArray(square);
      gl!.drawArrays(gl!.TRIANGLE_STRIP, 0, 4);
    }
    gl!.enable(gl!.DEPTH_TEST);
    gl!.depthFunc(gl!.LEQUAL);
    gl!.enable(gl!.CULL_FACE);
    gl!.frontFace(gl!.CW);
    gl!.blendFunc(gl!.ONE, gl!.ONE_MINUS_SRC_ALPHA);
    bars(p, 0, size, scale);
    gl!.disable(gl!.CULL_FACE);
    gl!.disable(gl!.DEPTH_TEST);
  }
  function draw() {
    if (!width || !found) return;
    upload();
    if (dark) {
      into(lit[0]);
      gl!.clearColor(0, 0, 0, 0);
      gl!.clear(gl!.COLOR_BUFFER_BIT);
      gl!.enable(gl!.BLEND);
      gl!.blendFunc(gl!.ONE, gl!.ONE_MINUS_SRC_ALPHA);
      bars(picture, 2, FLOOR, 1);
      gl!.disable(gl!.BLEND);
      for (const s of [1, 2.6]) {
        into(lit[1]);
        copy(lit[0], s / 700, 0, 1);
        into(lit[0]);
        copy(lit[1], 0, s / 350, 1);
      }
      dark = false;
    }
    // A small copy of the picture, blurred, is the glow around the light.
    solids(halo, glow[0], glow[0].width / width);
    gl!.disable(gl!.BLEND);
    into(glow[1]);
    copy(glow[0], 1 / glow[0].width, 0, 1);
    into(glow[0]);
    copy(glow[1], 0, 1 / glow[0].height, 1);
    solids(picture, undefined, ratio);
    gl!.blendFunc(gl!.ONE, gl!.ONE);
    copy(glow[0], 0.5 / glow[0].width, 0.5 / glow[0].height, GLOW);
    drawn(trip);
    if (trip === "over") trip = "none";
  }

  /** A slow machine gets fewer pixels before it gets fewer pictures. */
  function pace(took: number) {
    // Without a graphics chip a picture can take a tenth of a second, and then even fewer pixels are better.
    const least = took > 60 ? 0.6 : 1;
    slow = took > 60 ? slow + 5 : took > 22 ? slow + 1 : Math.max(0, slow - 1);
    if (slow <= 14 || Math.min(most, ratio) <= least) return;
    most = Math.max(least, Math.min(most, ratio) * 0.8);
    slow = 0;
    resize(width, height);
  }
  function tick(time: number) {
    asked = 0;
    // While a hand moves the picture each one is asked for on its own, so those count as well.
    if (last || time - before < 120) pace(time - before);
    before = time;
    // By the clock, so that a slow machine skips pictures and nothing takes longer.
    const passed = last ? Math.min(0.4, (time - last) / 1000) : 0.016;
    last = time;
    let more = false;
    const part = calm() ? 1 : 1 - Math.exp(-passed * 11);
    const near = (m: Now, key: (typeof MOVES)[number] | "lit" | "glow", to: number, close: number) => {
      const off = to - m[key];
      m[key] = Math.abs(off * (1 - part)) > close ? m[key] + off * part : to;
      if (m[key] !== to) more = true;
      return !!off;
    };
    for (const s of [...list, ...leaving]) {
      const m = now.get(s.key)!;
      if (m.wait > 0) {
        m.wait -= passed;
        more = true;
      } else for (const key of MOVES) if (near(m, key, s[key], 0.0008)) dark = dirty = true;
      if (near(m, "lit", (s.faint ? FAINT : 1) * dim, 0.01)) dark = dirty = true;
      if (near(m, "glow", hot?.(s) ? 1 : 0, 0.01)) dirty = true;
    }
    if (flight) {
      flight.t += passed;
      more = dirty = dark = true;
      for (const f of flight.all)
        if (f.into && !flight.landed.has(f) && flight.t > f.at + f.takes) {
          flight.landed.add(f);
          for (const m of now.values()) if (m.step === f.into && m.tone === f.toTone && m.look === "block") m.glow = 0.8;
        }
      if (flight.t > flight.ends) flight = undefined;
    }
    if (travel) {
      travel.t = Math.min(1, travel.t + passed / travel.takes);
      cam = travel.t < 1 ? between(travel.from, travel.to, ease(travel.t)) : travel.to;
      trip = travel.t < 1 ? "under way" : "over";
      if (travel.t === 1) travel = undefined;
      else more = true;
      dirty = true;
    }
    if (leaving.length && !more) {
      for (const s of leaving) now.delete(s.key);
      leaving = [];
      dirty = true;
    }
    if (dirty) {
      dirty = false;
      draw();
    }
    if (more) asked ||= requestAnimationFrame(tick);
  }

  function resize(w: number, h: number) {
    if (!w || !h) return;
    [width, height] = [w, h];
    const small = w < 700;
    ratio = Math.min(devicePixelRatio || 1, small ? 1.5 : most, most);
    [canvas.width, canvas.height] = [Math.round(w * ratio), Math.round(h * ratio)];
    for (const t of [...glow, found]) drop(t);
    const size = (v: number) => Math.max(64, Math.round(v / (small || !chip ? 3 : 2)));
    glow = [target(size(w), size(h), true), target(size(w), size(h), true)];
    found = target(w, h, true);
    dirty = false;
    // At once, or an empty canvas would flash.
    draw();
  }

  /** Puts everything at once where it is going. */
  function finish() {
    flight = undefined;
    for (const s of leaving) now.delete(s.key);
    leaving = [];
    for (const s of list) now.set(s.key, { ...s, lit: (s.faint ? FAINT : 1) * dim, glow: hot?.(s) ? 1 : 0, wait: 0, far: 0 });
    dark = true;
    redraw();
  }

  return {
    /** Solids go from the size and place they have to those they should have. */
    set(next: Solid[], rowHeight: number, flights: Flight[] = [], waits: (s: Solid) => number = () => 0) {
      const first = !list.length;
      const wanted = new Set(next.map((s) => s.key));
      leaving = [...list, ...leaving].filter((s) => now.has(s.key) && !wanted.has(s.key)).map((s) => ({ ...s, h0: 0, h1: 0 }));
      list = next;
      row = rowHeight;
      for (const s of next) {
        const m = now.get(s.key);
        if (m) Object.assign(m, { tone: s.tone, look: s.look, step: s.step, to: s.to, outcome: s.outcome, faint: s.faint, tall: s.tall });
        // The part of a layer that was not chosen comes down from its top.
        else now.set(s.key, { ...s, ...(s.faint ? { y0: s.y0 + s.h0, y1: s.y1 + s.h1 } : {}), h0: 0, h1: 0, lit: s.faint ? FAINT : dim, glow: 0, wait: 0, far: 0 });
      }
      const [x0, x1] = [Math.min(...next.map((s) => s.x0)), Math.max(...next.map((s) => s.x1))];
      const [z0, z1] = [Math.min(...next.map((s) => Math.min(s.z0, s.z1) - s.width)), Math.max(...next.map((s) => Math.max(s.z0, s.z1) + s.width))];
      area = [x0 - 2, z0 - 2, x1 - x0 + 4, z1 - z0 + 4];
      flight = undefined;
      if (first || calm()) return finish();
      if (flights.length) {
        flight = { t: 0, all: flights, landed: new Set(), ends: Math.max(...flights.map((f) => f.at + f.takes + f.spread)) + 0.05 };
        for (const s of [...next, ...leaving]) now.get(s.key)!.wait = waits(s);
      }
      dark = true;
      redraw();
    },
    finish,
    resize,
    redraw,
    get travelling() {
      return !!travel;
    },
    get camera() {
      return cam;
    },
    set camera(to: Camera) {
      travel = undefined;
      trip = "none";
      cam = to;
      redraw();
    },
    /** Where the camera is going, or is. */
    get aim() {
      return travel?.to ?? cam;
    },
    travel(to: Camera, takes = 0.45) {
      if (calm()) {
        travel = undefined;
        cam = to;
        trip = "over";
        return redraw();
      }
      travel = { from: cam, to, t: 0, takes };
      trip = "under way";
      redraw();
    },
    /** Makes some solids stand out. */
    light(which?: (s: Solid) => boolean) {
      hot = which;
      wake();
    },
    /** All of it is out of date. */
    fade(on: boolean) {
      dim = on ? 0.5 : 1;
      wake();
    },
    /** What is at a point, with some room for a finger. */
    pick({ x, y }: Point, reach = 3): Solid | undefined {
      if (!found || !order.length) return;
      into(found);
      gl.disable(gl.BLEND);
      gl.enable(gl.DEPTH_TEST);
      gl.enable(gl.SCISSOR_TEST);
      const [px, py] = [Math.round(x), Math.round(found.height - y)];
      gl.scissor(px - reach, py - reach, reach * 2 + 1, reach * 2 + 1);
      gl.clearColor(0, 0, 0, 0);
      gl.clear(gl.COLOR_BUFFER_BIT | gl.DEPTH_BUFFER_BIT);
      bars(picture, 1, found, 1);
      gl.disable(gl.SCISSOR_TEST);
      gl.disable(gl.DEPTH_TEST);
      const seen = new Uint8Array(4);
      for (const [a, b] of [[0, 0], [0, reach], [0, -reach], [reach, 0], [-reach, 0]]) {
        gl.readPixels(px + a, py + b, 1, 1, gl.RGBA, gl.UNSIGNED_BYTE, seen);
        const hit = order[seen[0] + seen[1] * 256 - 1];
        if (hit?.step) return hit;
      }
    },
    place: (x: number, y: number, z: number) => onScreen(cam, { x, y, z }),
    close() {
      cancelAnimationFrame(asked);
      asked = -1;
      gl.getExtension("WEBGL_lose_context")?.loseContext();
    },
  };
}
