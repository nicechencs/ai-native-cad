/**
 * Single source for CAD viewport stage, material, and shade controls.
 * WebGL, WebGPU, and the 2D fallback all read this module so a later
 * material or lighting change does not have to be copied three times.
 */

export type Rgb = readonly [number, number, number];

/** CSS stage colors. GPU fog is the same hex rounded to two decimals. */
export const STAGE_HEX = {
  lightTop: "#c5d0db",
  lightBottom: "#b4c0cc",
  darkTop: "#1e2630",
  darkBottom: "#141a21",
  hlrTop: "#f5f7fa",
  hlrBottom: "#dde5ee",
} as const;

export type StageKind = "light" | "dark" | "hlr";

/** Round a 0–1 channel to two decimals so shader literals stay stable. */
export function roundChannel(channel: number): number {
  return Math.round(channel * 100) / 100;
}

export function rgbFromHex(hex: string): Rgb {
  const value = Number.parseInt(hex.slice(1), 16);
  const channel = (shift: number) => roundChannel(((value >> shift) & 255) / 255);
  return [channel(16), channel(8), channel(0)];
}

export function stageFog(kind: StageKind): Rgb {
  if (kind === "hlr") return VIEWPORT_PALETTE.hlrFog;
  return rgbFromHex(kind === "light" ? STAGE_HEX.lightTop : STAGE_HEX.darkTop);
}

export const VIEWPORT_PALETTE = {
  body: [0.8, 0.83, 0.87] as Rgb,
  bodyBack: [0.38, 0.42, 0.48] as Rgb,
  selection: [0.2, 0.51, 0.96] as Rgb,
  selectionBack: [0.14, 0.36, 0.7] as Rgb,
  selectionEdge: [0.15, 0.45, 0.98] as Rgb,
  hover: [0.42, 0.71, 0.98] as Rgb,
  hoverBack: [0.26, 0.48, 0.7] as Rgb,
  hoverEdge: [0.34, 0.72, 0.98] as Rgb,
  measured: [0.16, 0.66, 0.74] as Rgb,
  measuredBack: [0.12, 0.45, 0.52] as Rgb,
  /** Provenance tint, including the bearing-seat wall. Kept distinct from body. */
  semantic: [0.44, 0.68, 0.84] as Rgb,
  semanticBack: [0.28, 0.44, 0.56] as Rgb,
  semanticEdge: [0.25, 0.7, 0.92] as Rgb,
  silhouette: [0.12, 0.16, 0.22] as Rgb,
  wireLight: [0.15, 0.39, 0.82] as Rgb,
  wireDark: [0.48, 0.72, 0.98] as Rgb,
  hlrEdge: [0.1, 0.14, 0.21] as Rgb,
  cavityFresnel: [0.54, 0.62, 0.72] as Rgb,
  hlrFog: [0.91, 0.93, 0.95] as Rgb,
  gridLight: [0.22, 0.3, 0.4] as Rgb,
  gridDark: [0.52, 0.62, 0.76] as Rgb,
  gridHlr: [0.28, 0.33, 0.41] as Rgb,
} as const;

export const SHADE = {
  keyLight: [0.42, 0.64, 0.68] as Rgb,
  fillLight: [-0.66, 0.18, 0.48] as Rgb,
  bounceLight: [-0.25, -0.78, 0.32] as Rgb,
  wrapBias: 0.4,
  wrapScale: 1.4,
  hemiGround: [0.42, 0.46, 0.52] as Rgb,
  hemiSky: [0.97, 0.98, 1] as Rgb,
  aoMin: 0.82,
  specPower: 64,
  key: 0.74,
  fill: 0.12,
  bounce: 0.04,
  ambient: 0.28,
  specular: [0.98, 0.99, 1] as Rgb,
  specStrength: 0.26,
  selectionSpec: 0.3,
  hoverSpec: 0.28,
  rim: [0.72, 0.8, 0.9] as Rgb,
  rimStrength: 0.08,
  backKey: 0.46,
  backFill: 0.16,
  cavityFresnelStrength: 0.08,
  fog: 0.045,
  semanticMix: 0.55,
  hoverMix: 0.44,
  hoverBackMix: 0.36,
  selectionMix: 0.72,
  selectionBackMix: 0.62,
  silhouetteAlphaLight: 0.94,
  silhouetteAlphaDark: 0.92,
  gridAlphaLight: 0.28,
  gridAlphaDark: 0.16,
  gridAlphaHlr: 0.16,
} as const;

/** GLSL / WGSL float literal. Integers gain a decimal so they stay floats. */
export function shaderFloat(value: number): string {
  if (Number.isInteger(value)) return `${value}.0`;
  return String(value);
}

export function shaderVec3(rgb: Rgb): string {
  return rgb.map(shaderFloat).join(", ");
}

/** Shared lighting setup. Both WebGPU solid shaders splice this in. */
export function wgslShadePrelude(): string {
  return `
  let V = vec3<f32>(0.0, 0.0, 1.0);
  let L1 = normalize(vec3<f32>(${shaderVec3(SHADE.keyLight)}));
  let L2 = normalize(vec3<f32>(${shaderVec3(SHADE.fillLight)}));
  let L3 = normalize(vec3<f32>(${shaderVec3(SHADE.bounceLight)}));
  let wrap1 = max(0.0, (dot(N, L1) + ${shaderFloat(SHADE.wrapBias)}) / ${shaderFloat(SHADE.wrapScale)});
  let diff2 = max(dot(N, L2), 0.0);
  let bounce = max(dot(N, L3), 0.0);
  let hemi = 0.5 + 0.5 * N.y;
  let hemi_ambient = mix(vec3<f32>(${shaderVec3(SHADE.hemiGround)}), vec3<f32>(${shaderVec3(SHADE.hemiSky)}), hemi);
  let ao = mix(${shaderFloat(SHADE.aoMin)}, 1.0, hemi);
  let H1 = normalize(L1 + V);
  let spec1 = pow(max(dot(N, H1), 0.0), ${shaderFloat(SHADE.specPower)});
  let fresnel = pow(1.0 - max(dot(N, V), 0.0), 3.0);`;
}

export function wgslBackLight(): string {
  return `
    let lum = (${shaderFloat(SHADE.ambient)} + ${shaderFloat(SHADE.backKey)} * wrap1 + ${shaderFloat(SHADE.backFill)} * diff2) * ao;
    lit = back_albedo * lum + vec3<f32>(${shaderVec3(VIEWPORT_PALETTE.cavityFresnel)}) * fresnel * ${shaderFloat(SHADE.cavityFresnelStrength)};`;
}

export function wgslFrontLight(): string {
  return `
    let direct_light = (${shaderFloat(SHADE.key)} * wrap1 + ${shaderFloat(SHADE.fill)} * diff2 + ${shaderFloat(SHADE.bounce)} * bounce) * vec3<f32>(1.0);
    let ambient_light = ${shaderFloat(SHADE.ambient)} * hemi_ambient;
    let specular = vec3<f32>(${shaderVec3(SHADE.specular)}) * spec1 * ${shaderFloat(SHADE.specStrength)};
    let rim_glow = vec3<f32>(${shaderVec3(SHADE.rim)}) * fresnel * ${shaderFloat(SHADE.rimStrength)};
    lit = albedo * (direct_light + ambient_light) * ao + specular + rim_glow;`;
}
