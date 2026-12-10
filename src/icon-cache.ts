// Inner SVG elements for each node type.
// All icons sourced from Lucide (ISC license), verified 2025-06.
// Stroke color is injected at render time; no fill.
const NODE_SVG_INNER: Record<string, string> = {
  manual_trigger: `<path d="M5 5a2 2 0 0 1 3.008-1.728l11.997 6.998a2 2 0 0 1 .003 3.458l-12 7A2 2 0 0 1 5 19z" />`,
  webhook:        `<path d="M12 6v16" /><path d="m19 13 2-1a9 9 0 0 1-18 0l2 1" /><path d="M9 11h6" /><circle cx="12" cy="4" r="2" />`,
  schedule:       `<circle cx="12" cy="12" r="10" /><path d="M12 6v6l4 2" />`,
  http_request:   `<path d="M7 7h10v10" /><path d="M7 17 17 7" />`,
  shell_exec:     `<path d="M12 19h8" /><path d="m4 17 6-6-6-6" />`,
  email_send:     `<path d="m22 7-8.991 5.727a2 2 0 0 1-2.009 0L2 7" /><rect x="2" y="4" width="20" height="16" rx="2" />`,
  file:           `<path d="M6 22a2 2 0 0 1-2-2V4a2 2 0 0 1 2-2h8a2.4 2.4 0 0 1 1.704.706l3.588 3.588A2.4 2.4 0 0 1 20 8v12a2 2 0 0 1-2 2z" /><path d="M14 2v5a1 1 0 0 0 1 1h5" />`,
  if_condition:   `<path d="M15 6a9 9 0 0 0-9 9V3" /><circle cx="18" cy="6" r="3" /><circle cx="6" cy="18" r="3" />`,
  switch:         `<circle cx="9" cy="12" r="3" /><rect width="20" height="14" x="2" y="5" rx="7" />`,
  loop:           `<path d="M3 12a9 9 0 0 1 9-9 9.75 9.75 0 0 1 6.74 2.74L21 8" /><path d="M21 3v5h-5" /><path d="M21 12a9 9 0 0 1-9 9 9.75 9.75 0 0 1-6.74-2.74L3 16" /><path d="M8 16H3v5" />`,
  stop:           `<rect width="18" height="18" x="3" y="3" rx="2" />`,
  merge:          `<path d="m8 6 4-4 4 4" /><path d="M12 2v10.3a4 4 0 0 1-1.172 2.872L4 22" /><path d="m20 22-5-5" />`,
  delay:          `<line x1="10" x2="14" y1="2" y2="2" /><line x1="12" x2="15" y1="14" y2="11" /><circle cx="12" cy="14" r="8" />`,
  wait:           `<path d="M5 22h14" /><path d="M5 2h14" /><path d="M17 22v-4.172a2 2 0 0 0-.586-1.414L12 12l-4.414 4.414A2 2 0 0 0 7 17.828V22" /><path d="M7 2v4.172a2 2 0 0 0 .586 1.414L12 12l4.414-4.414A2 2 0 0 0 17 6.172V2" />`,
  transform:      `<path d="M21 12a9 9 0 0 0-9-9 9.75 9.75 0 0 0-6.74 2.74L3 8" /><path d="M3 3v5h5" /><path d="M3 12a9 9 0 0 0 9 9 9.75 9.75 0 0 0 6.74-2.74L21 16" /><path d="M16 16h5v5" />`,
  json:           `<path d="M8 3H7a2 2 0 0 0-2 2v5a2 2 0 0 1-2 2 2 2 0 0 1 2 2v5c0 1.1.9 2 2 2h1" /><path d="M16 21h1a2 2 0 0 0 2-2v-5c0-1.1.9-2 2-2a2 2 0 0 1-2-2V5a2 2 0 0 0-2-2h-1" />`,
  set_variable:   `<line x1="5" x2="19" y1="9" y2="9" /><line x1="5" x2="19" y1="15" y2="15" />`,
  get_variable:   `<path d="M8 21s-4-3-4-9 4-9 4-9" /><path d="M16 3s4 3 4 9-4 9-4 9" /><line x1="15" x2="9" y1="9" y2="15" /><line x1="9" x2="15" y1="9" y2="15" />`,
  feed_parser:    `<path d="M4 11a9 9 0 0 1 9 9" /><path d="M4 4a16 16 0 0 1 16 16" /><circle cx="5" cy="19" r="1" />`,
  ai_prompt:      `<path d="M11.017 2.814a1 1 0 0 1 1.966 0l1.051 5.558a2 2 0 0 0 1.594 1.594l5.558 1.051a1 1 0 0 1 0 1.966l-5.558 1.051a2 2 0 0 0-1.594 1.594l-1.051 5.558a1 1 0 0 1-1.966 0l-1.051-5.558a2 2 0 0 0-1.594-1.594l-5.558-1.051a1 1 0 0 1 0-1.966l5.558-1.051a2 2 0 0 0 1.594-1.594z" /><path d="M20 2v4" /><path d="M22 4h-4" /><circle cx="4" cy="20" r="2" />`,
  ai_agent:       `<path d="M12 8V4H8" /><rect width="16" height="12" x="4" y="8" rx="2" /><path d="M2 14h2" /><path d="M20 14h2" /><path d="M15 13v2" /><path d="M9 13v2" />`,
  ai_memory:      `<path d="M12 18V5" /><path d="M15 13a4.17 4.17 0 0 1-3-4 4.17 4.17 0 0 1-3 4" /><path d="M17.598 6.5A3 3 0 1 0 12 5a3 3 0 1 0-5.598 1.5" /><path d="M17.997 5.125a4 4 0 0 1 2.526 5.77" /><path d="M18 18a4 4 0 0 0 2-7.464" /><path d="M19.967 17.483A4 4 0 1 1 12 18a4 4 0 1 1-7.967-.517" /><path d="M6 18a4 4 0 0 1-2-7.464" /><path d="M6.003 5.125a4 4 0 0 0-2.526 5.77" />`,
  text_splitter:  `<circle cx="6" cy="6" r="3" /><path d="M8.12 8.12 12 12" /><path d="M20 4 8.12 15.88" /><circle cx="6" cy="18" r="3" /><path d="M14.8 14.8 20 20" />`,
  database:       `<ellipse cx="12" cy="5" rx="9" ry="3" /><path d="M3 5V19A9 3 0 0 0 21 19V5" /><path d="M3 12A9 3 0 0 0 21 12" />`,
  notification:   `<path d="M10.268 21a2 2 0 0 0 3.464 0" /><path d="M3.262 15.326A1 1 0 0 0 4 17h16a1 1 0 0 0 .74-1.673C19.41 13.956 18 12.499 18 8A6 6 0 0 0 6 8c0 4.499-1.411 5.956-2.738 7.326" />`,
  code:           `<path d="m18 16 4-4-4-4" /><path d="m6 8-4 4 4 4" /><path d="m14.5 4-5 16" />`,
  output:         `<circle cx="12" cy="12" r="10" /><circle cx="12" cy="12" r="1" />`,
  note:           `<path d="M21 9a2.4 2.4 0 0 0-.706-1.706l-3.588-3.588A2.4 2.4 0 0 0 15 3H5a2 2 0 0 0-2 2v14a2 2 0 0 0 2 2h14a2 2 0 0 0 2-2z" /><path d="M15 3v5a1 1 0 0 0 1 1h5" />`,
  s3_storage:     `<path d="M17.5 19H9a7 7 0 1 1 6.71-9h1.79a4.5 4.5 0 1 1 0 9Z" />`,
  image_gen:      `<rect width="18" height="18" x="3" y="3" rx="2" ry="2" /><circle cx="9" cy="9" r="2" /><path d="m21 15-3.086-3.086a2 2 0 0 0-2.828 0L6 21" />`,
  save_to_folder: `<path d="M20 20a2 2 0 0 0 2-2V8a2 2 0 0 0-2-2h-7.9a2 2 0 0 1-1.69-.9L9.6 3.9A2 2 0 0 0 7.93 3H4a2 2 0 0 0-2 2v13a2 2 0 0 0 2 2Z" /><path d="M12 10v6" /><path d="m15 13-3 3-3-3" />`,
  collect_files:  `<path d="M12 10v6" /><path d="M9 13h6" /><path d="M20 20a2 2 0 0 0 2-2V8a2 2 0 0 0-2-2h-7.9a2 2 0 0 1-1.69-.9L9.6 3.9A2 2 0 0 0 7.93 3H4a2 2 0 0 0-2 2v13a2 2 0 0 0 2 2Z" />`,
  social_upload:  `<path d="M12 3v12" /><path d="m17 8-5-5-5 5" /><path d="M21 15v4a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2v-4" />`,
  text_to_file:   `<path d="M6 22a2 2 0 0 1-2-2V4a2 2 0 0 1 2-2h8a2.4 2.4 0 0 1 1.704.706l3.588 3.588A2.4 2.4 0 0 1 20 8v12a2 2 0 0 1-2 2z" /><path d="M14 2v5a1 1 0 0 0 1 1h5" /><path d="M8 13h8" /><path d="M8 17h5" />`,
  // Brand marks below, sourced verbatim from simple-icons npm package v16.28.0
  // (CC0-1.0), verified 2026-08. These render fill-mode at each brand's own
  // color (see NODE_BRAND_DOM_FILL / buildSvg), not the category-accent
  // stroke every icon above uses.
  discord:        `<path d="M20.317 4.3698a19.7913 19.7913 0 00-4.8851-1.5152.0741.0741 0 00-.0785.0371c-.211.3753-.4447.8648-.6083 1.2495-1.8447-.2762-3.68-.2762-5.4868 0-.1636-.3933-.4058-.8742-.6177-1.2495a.077.077 0 00-.0785-.037 19.7363 19.7363 0 00-4.8852 1.515.0699.0699 0 00-.0321.0277C.5334 9.0458-.319 13.5799.0992 18.0578a.0824.0824 0 00.0312.0561c2.0528 1.5076 4.0413 2.4228 5.9929 3.0294a.0777.0777 0 00.0842-.0276c.4616-.6304.8731-1.2952 1.226-1.9942a.076.076 0 00-.0416-.1057c-.6528-.2476-1.2743-.5495-1.8722-.8923a.077.077 0 01-.0076-.1277c.1258-.0943.2517-.1923.3718-.2914a.0743.0743 0 01.0776-.0105c3.9278 1.7933 8.18 1.7933 12.0614 0a.0739.0739 0 01.0785.0095c.1202.099.246.1981.3728.2924a.077.077 0 01-.0066.1276 12.2986 12.2986 0 01-1.873.8914.0766.0766 0 00-.0407.1067c.3604.698.7719 1.3628 1.225 1.9932a.076.076 0 00.0842.0286c1.961-.6067 3.9495-1.5219 6.0023-3.0294a.077.077 0 00.0313-.0552c.5004-5.177-.8382-9.6739-3.5485-13.6604a.061.061 0 00-.0312-.0286zM8.02 15.3312c-1.1825 0-2.1569-1.0857-2.1569-2.419 0-1.3332.9555-2.4189 2.157-2.4189 1.2108 0 2.1757 1.0952 2.1568 2.419 0 1.3332-.9555 2.4189-2.1569 2.4189zm7.9748 0c-1.1825 0-2.1569-1.0857-2.1569-2.419 0-1.3332.9554-2.4189 2.1569-2.4189 1.2108 0 2.1757 1.0952 2.1568 2.419 0 1.3332-.946 2.4189-2.1568 2.4189Z" />`,
  github:         `<path d="M12 .297c-6.63 0-12 5.373-12 12 0 5.303 3.438 9.8 8.205 11.385.6.113.82-.258.82-.577 0-.285-.01-1.04-.015-2.04-3.338.724-4.042-1.61-4.042-1.61C4.422 18.07 3.633 17.7 3.633 17.7c-1.087-.744.084-.729.084-.729 1.205.084 1.838 1.236 1.838 1.236 1.07 1.835 2.809 1.305 3.495.998.108-.776.417-1.305.76-1.605-2.665-.3-5.466-1.332-5.466-5.93 0-1.31.465-2.38 1.235-3.22-.135-.303-.54-1.523.105-3.176 0 0 1.005-.322 3.3 1.23.96-.267 1.98-.399 3-.405 1.02.006 2.04.138 3 .405 2.28-1.552 3.285-1.23 3.285-1.23.645 1.653.24 2.873.12 3.176.765.84 1.23 1.91 1.23 3.22 0 4.61-2.805 5.625-5.475 5.92.42.36.81 1.096.81 2.22 0 1.606-.015 2.896-.015 3.286 0 .315.21.69.825.57C20.565 22.092 24 17.592 24 12.297c0-6.627-5.373-12-12-12" />`,
  google_sheets:  `<path d="M11.318 12.545H7.91v-1.909h3.41v1.91zM14.728 0v6h6l-6-6zm1.363 10.636h-3.41v1.91h3.41v-1.91zm0 3.273h-3.41v1.91h3.41v-1.91zM20.727 6.5v15.864c0 .904-.732 1.636-1.636 1.636H4.909a1.636 1.636 0 0 1-1.636-1.636V1.636C3.273.732 4.005 0 4.909 0h9.318v6.5h6.5zm-3.273 2.773H6.545v7.909h10.91v-7.91zm-6.136 4.636H7.91v1.91h3.41v-1.91z" />`,
  notion:         `<path d="M4.459 4.208c.746.606 1.026.56 2.428.466l13.215-.793c.28 0 .047-.28-.046-.326L17.86 1.968c-.42-.326-.981-.7-2.055-.607L3.01 2.295c-.466.046-.56.28-.374.466zm.793 3.08v13.904c0 .747.373 1.027 1.214.98l14.523-.84c.841-.046.935-.56.935-1.167V6.354c0-.606-.233-.933-.748-.887l-15.177.887c-.56.047-.747.327-.747.933zm14.337.745c.093.42 0 .84-.42.888l-.7.14v10.264c-.608.327-1.168.514-1.635.514-.748 0-.935-.234-1.495-.933l-4.577-7.186v6.952L12.21 19s0 .84-1.168.84l-3.222.186c-.093-.186 0-.653.327-.746l.84-.233V9.854L7.822 9.76c-.094-.42.14-1.026.793-1.073l3.456-.233 4.764 7.279v-6.44l-1.215-.139c-.093-.514.28-.887.747-.933zM1.936 1.035l13.31-.98c1.634-.14 2.055-.047 3.082.7l4.249 2.986c.7.513.934.653.934 1.213v16.378c0 1.026-.373 1.634-1.68 1.726l-15.458.934c-.98.047-1.448-.093-1.962-.747l-3.129-4.06c-.56-.747-.793-1.306-.793-1.96V2.667c0-.839.374-1.54 1.447-1.632z" />`,
  telegram:       `<path d="M11.944 0A12 12 0 0 0 0 12a12 12 0 0 0 12 12 12 12 0 0 0 12-12A12 12 0 0 0 12 0a12 12 0 0 0-.056 0zm4.962 7.224c.1-.002.321.023.465.14a.506.506 0 0 1 .171.325c.016.093.036.306.02.472-.18 1.898-.962 6.502-1.36 8.627-.168.9-.499 1.201-.82 1.23-.696.065-1.225-.46-1.9-.902-1.056-.693-1.653-1.124-2.678-1.8-1.185-.78-.417-1.21.258-1.91.177-.184 3.247-2.977 3.307-3.23.007-.032.014-.15-.056-.212s-.174-.041-.249-.024c-.106.024-1.793 1.14-5.061 3.345-.48.33-.913.49-1.302.48-.428-.008-1.252-.241-1.865-.44-.752-.245-1.349-.374-1.297-.789.027-.216.325-.437.893-.663 3.498-1.524 5.83-2.529 6.998-3.014 3.332-1.386 4.025-1.627 4.476-1.635z" />`,
  stripe:         `<path d="M13.976 9.15c-2.172-.806-3.356-1.426-3.356-2.409 0-.831.683-1.305 1.901-1.305 2.227 0 4.515.858 6.09 1.631l.89-5.494C18.252.975 15.697 0 12.165 0 9.667 0 7.589.654 6.104 1.872 4.56 3.147 3.757 4.992 3.757 7.218c0 4.039 2.467 5.76 6.476 7.219 2.585.92 3.445 1.574 3.445 2.583 0 .98-.84 1.545-2.354 1.545-1.875 0-4.965-.921-6.99-2.109l-.9 5.555C5.175 22.99 8.385 24 11.714 24c2.641 0 4.843-.624 6.328-1.813 1.664-1.305 2.525-3.236 2.525-5.732 0-4.128-2.524-5.851-6.594-7.305h.003z" />`,
  // No safe verified brand mark exists for these two (Slack: pulled from
  // simple-icons pending trademark permission; SendGrid: never in it) — see
  // NODE_BRAND_DOM_FILL below, these two are deliberately absent from it and
  // stay on the ordinary monochrome/stroke path like every other action node.
  slack:          `<path d="M22 17a2 2 0 0 1-2 2H6.828a2 2 0 0 0-1.414.586l-2.202 2.202A.71.71 0 0 1 2 21.286V5a2 2 0 0 1 2-2h16a2 2 0 0 1 2 2z" />`,
  sendgrid:       `<path d="M14.536 21.686a.5.5 0 0 0 .937-.024l6.5-19a.496.496 0 0 0-.635-.635l-19 6.5a.5.5 0 0 0-.024.937l7.93 3.18a2 2 0 0 1 1.112 1.11z" /><path d="m21.854 2.147-10.94 10.939" />`,
};

// DOM fill color for each brand icon above (getIconSvg/wrapBrandIconSvg — real
// page elements, so a live CSS var() resolves and updates on theme switch for
// free). github/notion's canonical mark is near-black, illegible on
// Midnight's dark surfaces, so those two route through --brand-github /
// --brand-notion (variables.css: white on Midnight, true brand color on
// Paper) instead of a literal hex like the other four, which are legible on
// both themes as shipped by simple-icons.
const NODE_BRAND_DOM_FILL: Readonly<Record<string, string>> = {
  discord: "#5865F2",
  github: "var(--brand-github)",
  google_sheets: "#34A853",
  notion: "var(--brand-notion)",
  telegram: "#26A5E4",
  stripe: "#635BFF",
};

// Canvas bitmaps render into an offscreen Blob/ImageBitmap with no document
// context, so CSS var() never resolves there (confirmed against how
// createImageBitmap decodes an SVG Blob — it has no access to the host
// page's stylesheet cascade). github/notion resolve through the same live
// theme-color pipeline canvas/theme-colors.ts already provides for every
// other canvas color instead; the other four are already theme-safe literals
// and reuse the DOM fill value as-is.
function brandFillForCanvas(typeId: string): string | undefined {
  if (typeId === "github") return getCanvasColors().brandGithub;
  if (typeId === "notion") return getCanvasColors().brandNotion;
  return NODE_BRAND_DOM_FILL[typeId];
}

function buildSvg(typeId: string, inner: string, color: string, size: number): string {
  const brandFill = brandFillForCanvas(typeId);
  if (brandFill) {
    return `<svg xmlns="http://www.w3.org/2000/svg" width="${size}" height="${size}" viewBox="0 0 24 24" fill="${brandFill}" stroke="none">${inner}</svg>`;
  }
  return `<svg xmlns="http://www.w3.org/2000/svg" width="${size}" height="${size}" viewBox="0 0 24 24" fill="none" stroke="${color}" stroke-width="2" stroke-linecap="round" stroke-linejoin="round">${inner}</svg>`;
}

const _bitmapCache = new Map<string, ImageBitmap>();
const _loads = new Map<string, Promise<void>>();
const _failures = new Map<string, { attempts: number; at: number }>();
let _scale = 1;
let _deviceScale = 0;
let _deviceEpoch = 0;

/** A failed decode is tried again no sooner than this, and at most ICON_MAX_ATTEMPTS times in all. */
export const ICON_RETRY_DELAY_MS = 2000;
const ICON_MAX_ATTEMPTS = 3;

export type IconTier = 1 | 2 | 4;

/** Raster size multiple for a canvas zoom: bitmaps are drawn at 16 world units, so a zoomed-in canvas needs more pixels than the base bitmap holds. */
export function iconTier(scale: number): IconTier {
  return scale <= 1.25 ? 1 : scale <= 2.5 ? 2 : 4;
}

/** Sets the canvas zoom that getIconBitmap sizes its bitmaps for when the caller names no scale. */
export function setIconScale(zoom: number): void {
  _scale = zoom;
}

// Bitmaps are rasterised at the pixel ratio of the moment, so a change of display
// (or browser zoom) drops them all; loads still in flight for the old ratio are
// discarded when they land.
function pixelRatio(): number {
  return (typeof window === "undefined" ? 1 : window.devicePixelRatio) || 1;
}

function syncDeviceScale(): void {
  const dpr = pixelRatio();
  if (dpr === _deviceScale) return;
  const first = _deviceScale === 0;
  _deviceScale = dpr;
  if (first) return;
  _deviceEpoch++;
  for (const bitmap of _bitmapCache.values()) bitmap.close?.();
  _bitmapCache.clear();
  _loads.clear();
  _failures.clear();
}

function mayRetry(key: string): boolean {
  const failed = _failures.get(key);
  return !failed || (failed.attempts < ICON_MAX_ATTEMPTS && performance.now() - failed.at >= ICON_RETRY_DELAY_MS);
}

function cacheKey(typeId: string, color: string, tier: IconTier): string {
  return tier === 1 ? `${typeId}:${color}` : `${typeId}:${color}@${tier}`;
}

/**
 * The bitmap for a node icon at the current zoom, or null until it is ready. A
 * miss starts the load at once and requests a repaint when it lands; while a
 * sharper raster is still loading the base one is returned.
 */
export function getIconBitmap(typeId: string, color: string, scale: number = _scale): ImageBitmap | null {
  syncDeviceScale();
  const tier = iconTier(scale);
  if (tier > 1) {
    const sharp = _bitmapCache.get(cacheKey(typeId, color, tier));
    if (sharp) return sharp;
    void loadBitmap(typeId, color, tier);
  }
  const base = _bitmapCache.get(cacheKey(typeId, color, 1));
  if (base) return base;
  void loadBitmap(typeId, color, 1);
  return null;
}

// Chromium rejects createImageBitmap(svgBlob) with InvalidStateError, so the SVG goes through an <img> first.
// A data: URL, not a blob: URL: the production CSP's img-src allows data: but not blob:, so a blob URL
// loads in `tauri dev` and is blocked in a built app.
async function decodeSvg(svg: string): Promise<ImageBitmap> {
  const img = new Image();
  img.src = `data:image/svg+xml;charset=utf-8,${encodeURIComponent(svg)}`;
  await img.decode();
  return await createImageBitmap(img);
}

function loadBitmap(typeId: string, color: string, tier: IconTier): Promise<void> {
  syncDeviceScale();
  const key = cacheKey(typeId, color, tier);
  const existing = _loads.get(key);
  if (existing) return existing;
  const inner = NODE_SVG_INNER[typeId];
  if (!inner || !mayRetry(key)) return Promise.resolve();
  const epoch = _deviceEpoch;
  const load = (async (): Promise<boolean> => {
    try {
      const size = Math.round(pixelRatio() * 16 * tier);
      const bitmap = await decodeSvg(buildSvg(typeId, inner, color, size));
      if (epoch !== _deviceEpoch) {
        bitmap.close?.();
        return true;
      }
      _bitmapCache.set(key, bitmap);
      _failures.delete(key);
      markDirty();
      return true;
    } catch {
      // The canvas keeps drawing the accent letter for this icon until a retry lands.
      return false;
    }
  })().then((ok) => {
    if (ok || epoch !== _deviceEpoch) return;
    _failures.set(key, { attempts: (_failures.get(key)?.attempts ?? 0) + 1, at: performance.now() });
    _loads.delete(key);
  });
  _loads.set(key, load);
  return load;
}

import { getCanvasColors, resolveNoteColors } from "./canvas/theme-colors";
import { markDirty } from "./canvas/render-state";

// The exact, complete set of colors Node.ts's draw() can ever pass as
// `accent` to getIconBitmap (its one call site) — verified against
// statusAccent()/typeMeta() in canvas/Node.ts, not assumed. Only 5 distinct
// values despite 4 category + 3 status states existing: --cat-logic and
// --cat-utility are literal `var(--color-action-run)` / `var(--color-warning)`
// aliases in variables.css (:root, not re-declared per theme), so "success"
// and "running" status colors always equal "logic" and "utility" category
// colors — true in every theme, not a Midnight-only coincidence, confirmed
// against variables.css directly.
//
// Reads the LIVE theme tokens (getCanvasColors(), same shared cache Node.ts/
// Canvas.ts/Connector.ts/Minimap.ts use) rather than a hardcoded list:
// getIconBitmap does an exact string-key lookup (`${typeId}:${color}`) with
// no cross-theme fallback, so preloading colors that don't match the active
// theme would silently degrade every node icon to its plain-letter fallback.
export function accentColors(): string[] {
  const c = getCanvasColors();
  return [c.catAction, c.catAI, c.catLogic, c.catUtility, c.error];
}

// Minimap note chips draw the note icon in the note's own ink color, which is
// not always a category/status accent (default = textSecondary, blue = actionNav).
export function noteInkColors(): string[] {
  return [...new Set(Object.values(resolveNoteColors(getCanvasColors())).map((n) => n.text))];
}

const PRELOAD_CHUNK = 24;
const IDLE_TIMEOUT_MS = 300;
export const ICON_WAIT_MS = 200;
let _generation = 0;

function whenIdle(): Promise<void> {
  return new Promise((resolve) => {
    if (typeof requestIdleCallback === "function") requestIdleCallback(() => resolve(), { timeout: IDLE_TIMEOUT_MS });
    else setTimeout(resolve, 0);
  });
}

/**
 * Warms every node icon for the live theme, a few at a time between idle
 * callbacks so the work stays out of the way of first paint. Icons that are
 * drawn before their turn are loaded on demand by getIconBitmap. A newer call
 * (a theme switch) abandons the remaining work of an older one.
 */
export async function preloadAllIcons(): Promise<void> {
  const generation = ++_generation;
  const colors = accentColors();
  const pairs: Array<[string, string]> = [];
  for (const typeId of Object.keys(NODE_SVG_INNER)) for (const color of colors) pairs.push([typeId, color]);
  for (const color of noteInkColors()) pairs.push(["note", color]);
  for (let i = 0; i < pairs.length; i += PRELOAD_CHUNK) {
    await whenIdle();
    if (generation !== _generation) return;
    await Promise.allSettled(pairs.slice(i, i + PRELOAD_CHUNK).map(([typeId, color]) => loadBitmap(typeId, color, 1)));
  }
}

/** Resolves once the given node types have bitmaps for every accent color, or after `capMs`, whichever comes first, so a slow decode never holds up the caller. */
export function ensureIcons(typeIds: Iterable<string>, capMs: number = ICON_WAIT_MS): Promise<void> {
  const colors = accentColors();
  const tasks: Promise<void>[] = [];
  for (const typeId of new Set(typeIds)) for (const color of colors) tasks.push(loadBitmap(typeId, color, 1));
  return new Promise((resolve) => {
    const timer = setTimeout(resolve, capMs);
    void Promise.allSettled(tasks).then(() => { clearTimeout(timer); resolve(); });
  });
}

export function wrapIconSvg(inner: string): string {
  return `<svg class="icon-svg" xmlns="http://www.w3.org/2000/svg" width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round">${inner}</svg>`;
}

function wrapBrandIconSvg(inner: string, fill: string): string {
  return `<svg class="icon-svg" xmlns="http://www.w3.org/2000/svg" width="16" height="16" viewBox="0 0 24 24" fill="${fill}" stroke="none">${inner}</svg>`;
}

export function getIconSvg(typeId: string): string {
  const inner = NODE_SVG_INNER[typeId];
  if (!inner) return "";
  const brandFill = NODE_BRAND_DOM_FILL[typeId];
  return brandFill ? wrapBrandIconSvg(inner, brandFill) : wrapIconSvg(inner);
}
