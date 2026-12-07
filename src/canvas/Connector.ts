import type { CanvasNode } from "./Node";
import { getCanvasColors } from "./theme-colors";
import { markDirty } from "./render-state";

export interface ConnectorData {
  id: string;
  from_node: string;
  from_port: string;
  to_node: string;
  to_port: string;
  condition: string | null;
  on_success: string | null;
  on_failure: string | null;
}

/** Screen pixels; the delete button keeps this size at every zoom. */
export const WIRE_DELETE_RADIUS = 10;
export const WIRE_DELETE_HIT_RADIUS = 12;
export const WIRE_DELETE_T = 0.5;
/** Used instead of WIRE_DELETE_T on a wire with a success/failure pill, which sits at the midpoint. */
export const WIRE_DELETE_T_BRANCHED = 0.35;

const GLOW_ALPHA = 0.8;
/** Upper bound on hit-test segments; at this count a segment of the longest realistic wire is about 15 px. */
const HIT_MAX_SEGMENTS = 256;

export class Connector {
  data:        ConnectorData;
  private _selected    = false;
  private _hovered     = false;
  private _highlighted = false; // cut preview
  private _active      = false; // execution flow
  /** Set per frame by Canvas while a field references this wire's source node. */
  refColor: string | null = null;

  get selected(): boolean { return this._selected; }
  set selected(v: boolean) { if (v !== this._selected) { this._selected = v; markDirty(); } }

  get hovered(): boolean { return this._hovered; }
  set hovered(v: boolean) { if (v !== this._hovered) { this._hovered = v; markDirty(); } }

  get highlighted(): boolean { return this._highlighted; }
  set highlighted(v: boolean) { if (v !== this._highlighted) { this._highlighted = v; markDirty(); } }

  get active(): boolean { return this._active; }
  set active(v: boolean) { if (v !== this._active) { this._active = v; markDirty(); } }

  private _keyFn = ""; private _keyFp = ""; private _keyTn = ""; private _keyTp = "";
  private _fromKey = ""; private _toKey = "";

  /** "node:port" of the output end; rebuilt only when the wire's endpoints change. */
  get fromKey(): string {
    const d = this.data;
    if (this._keyFn !== d.from_node || this._keyFp !== d.from_port) {
      this._keyFn = d.from_node; this._keyFp = d.from_port; this._fromKey = `${d.from_node}:${d.from_port}`;
    }
    return this._fromKey;
  }

  /** "node:port" of the input end; rebuilt only when the wire's endpoints change. */
  get toKey(): string {
    const d = this.data;
    if (this._keyTn !== d.to_node || this._keyTp !== d.to_port) {
      this._keyTn = d.to_node; this._keyTp = d.to_port; this._toKey = `${d.to_node}:${d.to_port}`;
    }
    return this._toKey;
  }

  // Flow animation phase (0–1, driven by Canvas dt)
  flowPhase    = 0;

  constructor(data: ConnectorData) { this.data = data; }

  draw(ctx: CanvasRenderingContext2D, nodes: Map<string, CanvasNode>, dt = 0): void {
    const fn = nodes.get(this.data.from_node);
    const tn = nodes.get(this.data.to_node);
    if (!fn || !tn) return;

    const fp = fn.ports.find(p => p.id === this.data.from_port && !p.isInput);
    const tp = tn.ports.find(p => p.id === this.data.to_port  &&  p.isInput);
    if (!fp || !tp) return;

    if (this.active) this.flowPhase = (this.flowPhase + dt * 0.6) % 1;
    else this.flowPhase = 0;

    this.drawCurve(ctx, fp.x, fp.y, tp.x, tp.y);

    // Draw success/failure branch labels at wire midpoint
    if (this.data.on_success !== null || this.data.on_failure !== null) {
      const colors = getCanvasColors();
      const dx = Math.abs(tp.x - fp.x);
      const cp = Math.max(dx * 0.55, 80);
      const mx = bez(fp.x, fp.x + cp, tp.x - cp, tp.x, 0.5);
      const my = bez(fp.y, fp.y, tp.y, tp.y, 0.5);

      const label = this.data.on_success !== null ? "\u2713" : "\u2717";
      const bg    = this.data.on_success !== null ? colors.actionRun : colors.error;

      ctx.save();
      ctx.font         = "bold 9px -apple-system, BlinkMacSystemFont, sans-serif";
      ctx.textAlign    = "center";
      ctx.textBaseline = "middle";
      const tw = ctx.measureText(label).width;
      const pw = tw + 8;
      const ph = 14;
      const rx = 5;
      const bx = mx - pw / 2;
      const by = my - ph / 2;

      ctx.beginPath();
      ctx.moveTo(bx + rx, by);
      ctx.lineTo(bx + pw - rx, by);
      ctx.quadraticCurveTo(bx + pw, by, bx + pw, by + rx);
      ctx.lineTo(bx + pw, by + ph - rx);
      ctx.quadraticCurveTo(bx + pw, by + ph, bx + pw - rx, by + ph);
      ctx.lineTo(bx + rx, by + ph);
      ctx.quadraticCurveTo(bx, by + ph, bx, by + ph - rx);
      ctx.lineTo(bx, by + rx);
      ctx.quadraticCurveTo(bx, by, bx + rx, by);
      ctx.closePath();
      ctx.fillStyle = bg;
      ctx.fill();
      ctx.fillStyle = "#ffffff";
      ctx.fillText(label, mx, my);
      ctx.restore();
    }
  }

  drawCurve(
    ctx: CanvasRenderingContext2D,
    x1: number, y1: number,
    x2: number, y2: number,
    overrideColor?: string
  ): void {
    const dx = Math.abs(x2 - x1);
    const cp = Math.max(dx * 0.55, 80);

    // ── Main curve ──────────────────────────────────────────────────────────
    const colors = getCanvasColors();
    let color: string;
    if (overrideColor)         color = overrideColor;
    else if (this.highlighted) color = colors.error;
    else if (this.selected)    color = colors.actionNav;
    else if (this.refColor)    color = this.refColor;
    else if (this.active)      color = colors.actionRun;
    else if (this.hovered)     color = colors.wireHover;
    else                       color = colors.wire;

    ctx.save();
    ctx.beginPath();
    ctx.moveTo(x1, y1);
    ctx.bezierCurveTo(x1 + cp, y1, x2 - cp, y2, x2, y2);
    ctx.strokeStyle = color;
    ctx.lineWidth   = this.selected || this.active || this.refColor ? 2 : 1.5;
    ctx.lineCap     = "round";
    // Resting-state wires read as schematic/blueprint (dashed), matching the
    // canvas's own dot-grid background. Active flow (moving glow-dot) and an
    // explicit selection/cut-highlight already carry their own strong solid
    // signal, so those stay solid rather than competing with the dash.
    // A conditional edge is dashed by the same rule as any other resting edge.
    if (!this.active && !this.selected && !this.highlighted && !this.refColor) ctx.setLineDash([5, 4]);
    ctx.stroke();
    ctx.setLineDash([]);

    // ── Flow pulse (active execution) ───────────────────────────────────────
    if (this.active) {
      const p = this.flowPhase;
      // Draw a moving glow dot along the bezier
      const bx = bez(x1, x1+cp, x2-cp, x2, p);
      const by = bez(y1, y1,    y2,    y2, p);

      // Glow
      try {
        const g = ctx.createRadialGradient(bx, by, 0, bx, by, 10);
        g.addColorStop(0, colors.actionRun);
        g.addColorStop(1, "transparent");
        ctx.save();
        ctx.globalAlpha = GLOW_ALPHA;
        ctx.beginPath();
        ctx.arc(bx, by, 10, 0, Math.PI * 2);
        ctx.fillStyle = g;
        ctx.fill();
        ctx.restore();
      } catch {
        // addColorStop throws on a colour string the browser cannot parse; the glow is decorative, so draw the dot alone.
      }

      // Dot
      ctx.beginPath();
      ctx.arc(bx, by, 3, 0, Math.PI * 2);
      ctx.fillStyle = colors.actionRun;
      ctx.fill();
    }

    // ── Arrowhead at destination ────────────────────────────────────────────
    const arrowColor = this.selected ? colors.actionNav : this.active ? colors.actionRun : color;
    this.drawArrow(ctx, x1, y1, x2, y2, cp, arrowColor);

    ctx.restore();
  }

  private drawArrow(
    ctx: CanvasRenderingContext2D,
    x1: number, y1: number,
    x2: number, y2: number,
    cp: number,
    color: string
  ): void {
    const t     = 0.985;
    const prevX = bez(x1, x1+cp, x2-cp, x2, t);
    const prevY = bez(y1, y1,    y2,    y2, t);
    const angle = Math.atan2(y2 - prevY, x2 - prevX);
    const size  = 6;

    ctx.save();
    ctx.translate(x2, y2);
    ctx.rotate(angle);
    ctx.beginPath();
    ctx.moveTo(0, 0);
    ctx.lineTo(-size, -size * 0.5);
    ctx.lineTo(-size * 0.65, 0);
    ctx.lineTo(-size,  size * 0.5);
    ctx.closePath();
    ctx.fillStyle = color;
    ctx.setLineDash([]);
    ctx.fill();
    ctx.restore();
  }

  containsPoint(wx: number, wy: number, nodes: Map<string, CanvasNode>, tol = 8): boolean {
    if (!Number.isFinite(wx) || !Number.isFinite(wy) || !(tol > 0)) return false;
    const fn = nodes.get(this.data.from_node);
    const tn = nodes.get(this.data.to_node);
    if (!fn || !tn) return false;
    const fp = fn.ports.find(p => p.id === this.data.from_port && !p.isInput);
    const tp = tn.ports.find(p => p.id === this.data.to_port  &&  p.isInput);
    if (!fp || !tp) return false;
    const cp = Math.max(Math.abs(tp.x - fp.x) * 0.55, 80);
    if (wx < Math.min(fp.x, tp.x - cp) - tol || wx > Math.max(tp.x, fp.x + cp) + tol
      || wy < Math.min(fp.y, tp.y) - tol || wy > Math.max(fp.y, tp.y) + tol) return false;
    // The control-polygon length bounds the arc length, so segments of at most `tol` keep the polyline within a fraction of `tol` of the curve at any wire length or zoom.
    const polyLen = cp + Math.abs(tp.x - fp.x - 2 * cp) + cp + Math.abs(tp.y - fp.y);
    const steps = Math.min(HIT_MAX_SEGMENTS, Math.max(16, Math.ceil(polyLen / tol)));
    const tolSq = tol * tol;
    let px = fp.x, py = fp.y;
    for (let i = 1; i <= steps; i++) {
      const t = i / steps;
      const qx = bez(fp.x, fp.x + cp, tp.x - cp, tp.x, t);
      const qy = bez(fp.y, fp.y,      tp.y,      tp.y, t);
      if (distToSegmentSq(wx, wy, px, py, qx, qy) < tolSq) return true;
      px = qx; py = qy;
    }
    return false;
  }

  /**
   * Where the delete button sits on this wire, in world space. Null when an
   * endpoint cannot be resolved, or when the anchor lies within `clearance`
   * of either end port.
   */
  deleteButtonAnchor(nodes: Map<string, CanvasNode>, clearance = 0): { x: number; y: number } | null {
    const fn = nodes.get(this.data.from_node);
    const tn = nodes.get(this.data.to_node);
    if (!fn || !tn) return null;
    const fp = fn.ports.find(p => p.id === this.data.from_port && !p.isInput);
    const tp = tn.ports.find(p => p.id === this.data.to_port  &&  p.isInput);
    if (!fp || !tp) return null;
    const cp = Math.max(Math.abs(tp.x - fp.x) * 0.55, 80);
    const branched = this.data.on_success !== null || this.data.on_failure !== null;
    const t = branched ? WIRE_DELETE_T_BRANCHED : WIRE_DELETE_T;
    const x = bez(fp.x, fp.x + cp, tp.x - cp, tp.x, t);
    const y = bez(fp.y, fp.y, tp.y, tp.y, t);
    if (Math.hypot(x - fp.x, y - fp.y) < clearance || Math.hypot(x - tp.x, y - tp.y) < clearance) return null;
    return { x, y };
  }

  toWorkflowEdge(): object {
    return {
      id:         this.data.id,
      from_node:  this.data.from_node,
      from_port:  this.data.from_port,
      to_node:    this.data.to_node,
      to_port:    this.data.to_port,
      condition:  this.data.condition,
      on_success: this.data.on_success,
      on_failure: this.data.on_failure,
    };
  }
}

// ── Pending connector while dragging ─────────────────────────────────────────

/**
 * "forward": started on an output, ends on an input.
 * "reverse": started on an input, ends on an output.
 * "move":    started on an output with Ctrl/Cmd held; ends on another output,
 *            which takes over every wire the start output has.
 */
export type PendingDirection = "forward" | "reverse" | "move";

export class PendingConnector {
  /** Node and port the drag started on, whichever side of the wire that is. */
  fromNode: string;
  fromPort: string;
  fromX: number; fromY: number;
  toX:   number; toY:   number;
  readonly direction: PendingDirection;

  constructor(fromNode: string, fromPort: string, x: number, y: number, direction: PendingDirection = "forward") {
    this.fromNode = fromNode; this.fromPort = fromPort;
    this.fromX = x; this.fromY = y; this.toX = x; this.toY = y;
    this.direction = direction;
  }

  draw(ctx: CanvasRenderingContext2D): void {
    const reverse = this.direction === "reverse";
    const [x1, y1, x2, y2] = reverse
      ? [this.toX, this.toY, this.fromX, this.fromY]
      : [this.fromX, this.fromY, this.toX, this.toY];
    const cp = Math.max(Math.abs(x2 - x1) * 0.55, 80);
    ctx.save();
    ctx.beginPath();
    ctx.moveTo(x1, y1);
    ctx.bezierCurveTo(x1 + cp, y1, x2 - cp, y2, x2, y2);
    ctx.strokeStyle = getCanvasColors().actionNav;
    ctx.lineWidth   = 1.5;
    ctx.setLineDash([5, 4]);
    ctx.stroke();
    ctx.restore();
  }
}

let _ec = 0;
export function newConnectorId(): string { return `e_${Date.now()}_${_ec++}`; }

function distToSegmentSq(px: number, py: number, ax: number, ay: number, bx: number, by: number): number {
  const dx = bx - ax, dy = by - ay;
  const lenSq = dx * dx + dy * dy;
  const t = lenSq === 0 ? 0 : Math.max(0, Math.min(1, ((px - ax) * dx + (py - ay) * dy) / lenSq));
  const ex = px - (ax + t * dx), ey = py - (ay + t * dy);
  return ex * ex + ey * ey;
}

function bez(p0:number,p1:number,p2:number,p3:number,t:number):number {
  const m=1-t; return m*m*m*p0+3*m*m*t*p1+3*m*t*t*p2+t*t*t*p3;
}
