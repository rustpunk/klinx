// The camera of the 3D view. It has no perspective, so equal numbers are
// equally tall wherever they stand. Nothing here draws.
import type { Point } from "./layout";

export type Spot = { x: number; y: number; z: number };
/** Where it looks, at what size, from which side, and where on the screen that point is. */
export type Camera = { x: number; z: number; zoom: number; around: number; tilt: number; left: number; top: number };
export type Side = Pick<Camera, "around" | "tilt">;
export type Room = { left: number; top: number; right: number; bottom: number };

/** The height that the camera turns about. */
export const MIDDLE = 0.6;
export const ABOVE = 1.5;
const FLAT = 0.14;
const NEAREST = 230;

const dot = (a: number[], b: number[]) => a[0] * b[0] + a[1] * b[1] + a[2] * b[2];

/** The directions that are right, up and towards the eye on the screen. */
export function axes({ around, tilt }: Side) {
  const [s, c, S, C] = [Math.sin(around), Math.cos(around), Math.sin(tilt), Math.cos(tilt)];
  return { right: [c, 0, -s], up: [-s * S, C, -c * S], eye: [s * C, S, c * C] };
}

/** Where a place in the scene is on the screen. */
export function onScreen(cam: Camera, { x, y, z }: Spot): Point {
  const { right, up } = axes(cam);
  const d = [x - cam.x, y - MIDDLE, z - cam.z];
  return { x: cam.left + dot(d, right) * cam.zoom, y: cam.top - dot(d, up) * cam.zoom };
}

/** The camera that shows all these places as large as they fit. */
export function frame(spots: Spot[], side: Side, width: number, height: number, room: Room): Camera {
  const middle = (of: (s: Spot) => number) => (Math.min(...spots.map(of)) + Math.max(...spots.map(of))) / 2;
  const cam = { ...side, x: middle((s) => s.x), z: middle((s) => s.z), zoom: 1, left: 0, top: 0 };
  const seen = spots.map((s) => onScreen(cam, s));
  const [x0, x1] = [Math.min(...seen.map((p) => p.x)), Math.max(...seen.map((p) => p.x))];
  const [y0, y1] = [Math.min(...seen.map((p) => p.y)), Math.max(...seen.map((p) => p.y))];
  const zoom = Math.max(1, Math.min(190, (width - room.left - room.right) / (x1 - x0), (height - room.top - room.bottom) / (y1 - y0)));
  return { ...cam, zoom, left: (width + room.left - room.right) / 2 - ((x0 + x1) / 2) * zoom, top: (height + room.top - room.bottom) / 2 - ((y0 + y1) / 2) * zoom };
}

/** Closer or further, while the place under `at` stays there. */
export function zoomed(cam: Camera, by: number, at: Point, least: number): Camera {
  const zoom = Math.max(least, Math.min(NEAREST, cam.zoom * by));
  const k = zoom / cam.zoom;
  return { ...cam, zoom, left: at.x - (at.x - cam.left) * k, top: at.y - (at.y - cam.top) * k };
}

/** Turned about the place that is under `at`, so that what is looked at stays put. */
export function turned(cam: Camera, around: number, tilt: number, at: Point): Camera {
  const { right, up, eye } = axes(cam);
  const [a, b] = [(at.x - cam.left) / cam.zoom, (cam.top - at.y) / cam.zoom];
  const down = (up[1] * b) / eye[1];
  return {
    x: cam.x + right[0] * a + up[0] * b - eye[0] * down,
    z: cam.z + right[2] * a + up[2] * b - eye[2] * down,
    zoom: cam.zoom,
    left: at.x,
    top: at.y,
    around: cam.around + around,
    tilt: Math.max(FLAT, Math.min(ABOVE, cam.tilt + tilt)),
  };
}

/** Moved so that at least one of the places stays in sight. */
export function kept(cam: Camera, spots: Spot[], width: number, height: number, edge = 60): Camera {
  const seen = spots.map((s) => onScreen(cam, s));
  const by = (all: number[], size: number) => Math.max(0, edge - Math.max(...all)) - Math.max(0, Math.min(...all) - size + edge);
  return { ...cam, left: cam.left + by(seen.map((p) => p.x), width), top: cam.top + by(seen.map((p) => p.y), height) };
}

/** Part of the way from one camera to another. */
export function between(a: Camera, b: Camera, t: number): Camera {
  // Both look at the same place, or the picture would swing away on its way.
  const start = onScreen(a, { x: b.x, y: MIDDLE, z: b.z });
  const mix = (from: number, to: number) => from + (to - from) * t;
  return { x: b.x, z: b.z, zoom: a.zoom * (b.zoom / a.zoom) ** t, around: mix(a.around, b.around), tilt: mix(a.tilt, b.tilt), left: mix(start.x, b.left), top: mix(start.y, b.top) };
}
