// 多人协作光标效果：像 Figma 里的协作者一样，在区块进入视口时移动光标、
// 拉出参考线、框选目标元素并实时显示尺寸；鼠标移动时还会有光标绕着指针转。
// 仅在桌面精细指针、未开启「减弱动态效果」时启用。
const COLORS = [
  "blue",
  "red",
  "green",
  "ochre",
  "violet",
  "pink",
  "rust",
  "pine",
  "deep",
  "olive",
  "maroon",
];
const NAMES = ["Ada", "Leo", "Mia", "Kai", "Zoe", "Max", "Ivy", "Sam", "Noa", "Eli", "Rui", "Tess", "Jun", "Oli"];

const ICONS = {
  arrow: '<path class="body" d="M2 2L14 6.7L8.7 8.7L6.7 14Z"/>',
  cross:
    '<path class="rim" d="M8 2.5V13.5M2.5 8H13.5"/><circle class="rim" cx="8" cy="8" r="2.8"/><path class="ink" d="M8 2.5V13.5M2.5 8H13.5"/><circle class="ink" cx="8" cy="8" r="2.8"/>',
  ibeam:
    '<path class="rim" d="M6 2.5H10M6 13.5H10M8 2.5V13.5"/><path class="ink" d="M6 2.5H10M6 13.5H10M8 2.5V13.5"/>',
  resize:
    '<path class="rim" d="M4 4L12 12M4 4V7.5M4 4H7.5M12 12V8.5M12 12H8.5"/><path class="ink" d="M4 4L12 12M4 4V7.5M4 4H7.5M12 12V8.5M12 12H8.5"/>',
  pen: '<path class="body" d="M2 14L3.3 10L10.6 2.7L13.3 5.4L6 12.7Z"/>',
};

const OFFSETS = {
  arrow: { x: 2, y: 2 },
  cross: { x: 8, y: 8 },
  ibeam: { x: 8, y: 8 },
  resize: { x: 8, y: 8 },
  pen: { x: 2, y: 14 },
};

const ARROW_HEADING = Math.atan2(-1, -1);
const now = () => performance.now();
const clamp = (v, min, max) => Math.min(Math.max(v, min), max);
const rand = (min, max) => min + Math.random() * (max - min);

// 与 Winc 网站同一条缓动：先用 0.86 次幂起步，再走 smootherstep。
const ease = (p) => {
  const t = p ** 0.86;
  return t * t * t * (10 - 15 * t + 6 * t * t);
};

const resolvePoint = (pt) => (typeof pt === "function" ? pt() : pt);

/* ---------- 文字「被输入」：CSS Custom Highlight 让未输入的文字透明 ---------- */

const supportsHighlights =
  typeof CSS !== "undefined" && "highlights" in CSS && typeof Highlight !== "undefined";
const untyped = supportsHighlights ? new Highlight() : null;
if (supportsHighlights) CSS.highlights.set("rv-untyped", untyped);

const textRecords = new Map();

function prepareType(el) {
  const cached = textRecords.get(el);
  if (cached) return cached;
  const nodes = [];
  const walker = document.createTreeWalker(el, NodeFilter.SHOW_TEXT);
  let node = walker.nextNode();
  while (node) {
    if (node.data.length) nodes.push(node);
    node = walker.nextNode();
  }
  const total = nodes.reduce((sum, n) => sum + n.data.length, 0);
  const record = { el, nodes, total, range: null, done: total === 0 };
  if (supportsHighlights && total > 0) {
    const range = document.createRange();
    range.setStart(nodes[0], 0);
    range.setEnd(nodes[nodes.length - 1], nodes[nodes.length - 1].data.length);
    untyped.add(range);
    record.range = range;
  }
  textRecords.set(el, record);
  return record;
}

function locateChar(record, count) {
  let remain = Math.max(0, Math.min(count, record.total));
  for (const node of record.nodes) {
    if (remain <= node.data.length) return { node, offset: remain };
    remain -= node.data.length;
  }
  const last = record.nodes[record.nodes.length - 1];
  return { node: last, offset: last.data.length };
}

function setTyped(record, count) {
  const c = Math.max(0, Math.min(count, record.total));
  if (c >= record.total) {
    if (record.done) return;
    record.done = true;
    if (record.range) {
      try {
        untyped.delete(record.range);
      } catch {}
    }
    if (!supportsHighlights) record.el.classList.add("is-in");
    return;
  }
  if (record.range) {
    const pos = locateChar(record, c);
    try {
      record.range.setStart(pos.node, pos.offset);
    } catch {}
  }
}

// 光标当前应处的字符位置（第 count 个字符的左边 / 上一字符的右边）。
function caretPos(record, count) {
  const nodes = record.nodes;
  if (!nodes.length) {
    const r = record.el.getBoundingClientRect();
    return { x: r.left, y: r.top + r.height / 2 };
  }
  const { node, offset } = locateChar(record, count);
  const range = document.createRange();
  let atEnd = offset >= node.data.length;
  if (!atEnd) {
    range.setStart(node, offset);
    range.setEnd(node, offset + 1);
  } else {
    range.setStart(node, Math.max(0, node.data.length - 1));
    range.setEnd(node, node.data.length);
  }
  const rects = range.getClientRects();
  const rect = rects[0] ?? node.parentElement?.getBoundingClientRect();
  if (!rect) return { x: 0, y: 0 };
  return {
    x: atEnd ? rect.right : rect.left,
    y: rect.top + rect.height / 2,
  };
}

let events = [];
let drivers = [];
let hands = [];
let handSeq = 0;
let rafId = 0;
let handsLayer = null;
let orbit = null;
let orbitCooldown = 0;
let pointer = { x: 0, y: 0 };

const isEnabled = () =>
  window.matchMedia("(hover: hover) and (pointer: fine)").matches &&
  !window.matchMedia("(prefers-reduced-motion: reduce)").matches &&
  window.innerWidth >= 768;

function after(t, fn) {
  events.push({ t, fn });
  kick();
}

function drive(t0, t1, fn) {
  drivers.push({ t0, t1, fn });
  kick();
}

function kick() {
  if (!rafId) rafId = requestAnimationFrame(tick);
}

function tick() {
  rafId = 0;
  const t = now();

  for (let i = events.length - 1; i >= 0; i--) {
    if (events[i].t > t) continue;
    const e = events.splice(i, 1)[0];
    try {
      e.fn();
    } catch (err) {
      console.error(err);
    }
  }

  for (let i = drivers.length - 1; i >= 0; i--) {
    const d = drivers[i];
    if (t < d.t0) continue;
    const p = Math.min((t - d.t0) / Math.max(d.t1 - d.t0, 1), 1);
    d.fn(ease(p), p);
    if (p >= 1) drivers.splice(i, 1);
  }

  if (orbit) {
    if (t >= orbit.until) endOrbit(t);
    else updateOrbit(t);
  }

  for (const hand of [...hands]) {
    if (!hand.orbit) {
      hand.update(t);
      hand.paint();
    }
  }

  // 空闲的协作者会小幅游走；闲置久了就从最近边缘离开，页面保持安静。
  for (const hand of [...hands]) {
    if (hand.leaving || hand.orbit) continue;
    if (t < hand.free) continue;

    if (hand.idleAt == null) {
      hand.idleAt = t;
      hand.nextWanderAt = t + rand(550, 1450);
      hand.exitAt = t + 2800;
    }
    if (t >= hand.exitAt) {
      exitHand(hand, t);
      continue;
    }
    if (t >= hand.nextWanderAt) {
      const from = { x: hand.pos.x, y: hand.pos.y };
      const ang = Math.random() * Math.PI * 2;
      const len = rand(26, 68);
      const to = {
        x: clamp(from.x + Math.cos(ang) * len, 24, window.innerWidth - 24),
        y: clamp(from.y + Math.sin(ang) * len, 24, window.innerHeight - 24),
      };
      const dur = rand(800, 1300);
      hand.acts.push({
        t0: t,
        t1: t + dur,
        from,
        to,
        tool: "arrow",
        bow: (Math.random() < 0.5 ? -1 : 1) * rand(0.06, 0.14),
      });
      hand.at = to;
      hand.free = t + dur;
      hand.nextWanderAt = t + dur + rand(650, 1500);
    }
  }

  if (events.length || drivers.length || orbit || hands.length) kick();
}

class Hand {
  constructor(index, x, y) {
    this.color = COLORS[index % COLORS.length];
    this.name = NAMES[index % NAMES.length];
    this.el = document.createElement("i");
    this.el.className = `rv-hand k-${this.color}`;
    this.icon = document.createElement("span");
    this.icon.className = "rv-icon";
    this.tag = document.createElement("span");
    this.tag.className = "rv-tag";
    this.tag.textContent = this.name;
    this.tag.style.rotate = `${rand(-5, 5)}deg`;
    this.el.append(this.icon, this.tag);
    this.el.style.opacity = "0";
    handsLayer.append(this.el);

    this.pos = { x, y };
    this.at = { x, y };
    this.acts = [];
    this.heading = ARROW_HEADING;
    this.tool = null;
    this.nextTool = "arrow";
    this.down = false;
    this.nextDown = false;
    this.free = now();
    this.idleAt = null;
    this.nextWanderAt = 0;
    this.exitAt = 0;
    this.leaving = false;
    this.orbit = false;
    this.setTool("arrow");
    this.paint();
    requestAnimationFrame(() => {
      this.el.style.opacity = "1";
    });
  }

  setTool(tool) {
    if (this.tool === tool) return;
    this.tool = tool;
    this.icon.innerHTML = `<svg viewBox="0 0 16 16">${ICONS[tool]}</svg>`;
    this.el.dataset.tool = tool;
    const off = OFFSETS[tool];
    this.icon.style.transformOrigin = `${off.x}px ${off.y}px`;
  }

  place(pos, tool = "arrow", down = false) {
    const dx = pos.x - this.pos.x;
    const dy = pos.y - this.pos.y;
    if (Math.hypot(dx, dy) > 0.6) {
      const target = Math.atan2(dy, dx);
      this.heading += Math.atan2(Math.sin(target - this.heading), Math.cos(target - this.heading)) * 0.25;
    }
    this.pos = pos;
    this.nextTool = tool;
    this.nextDown = down;
  }

  paint() {
    if (this.nextDown !== this.down) {
      this.down = this.nextDown;
      this.el.classList.toggle("is-down", this.down);
    }
    if (this.tool !== this.nextTool) this.setTool(this.nextTool);
    const off = OFFSETS[this.tool];
    const rot = this.tool === "arrow" ? this.heading - ARROW_HEADING : 0;
    this.el.style.transform = `translate(${this.pos.x - off.x}px, ${this.pos.y - off.y}px)`;
    this.icon.style.rotate = rot ? `${rot}rad` : "";
  }

  update(t) {
    while (this.acts.length > 1 && this.acts[0].t1 < t) this.acts.shift();
    const act = this.acts.find((a) => t < a.t1) ?? this.acts[this.acts.length - 1];
    if (!act) return;
    const down = !!act.down && t >= act.t0 && t < act.t1;
    const p = clamp((t - act.t0) / Math.max(act.t1 - act.t0, 1), 0, 1);
    if (act.path) {
      this.place(act.path(p, t), act.tool ?? "arrow", down);
      return;
    }
    const e = act.ease ? act.ease(p) : ease(p);
    const from = resolvePoint(act.from);
    const to = resolvePoint(act.to);

    if (p <= 0) {
      this.place(from, act.tool ?? "arrow", down);
      return;
    }
    if (e >= 1) {
      this.place(to, act.tool ?? "arrow", down && p < 1);
      return;
    }
    const bow = act.bow ?? 0;
    const dx = to.x - from.x;
    const dy = to.y - from.y;
    const f = bow * Math.sin(Math.PI * e);
    this.place(
      { x: from.x + dx * e - dy * f, y: from.y + dy * e + dx * f },
      act.tool ?? "arrow",
      down,
    );
  }
}

function nearestEdge(p) {
  const sides = [p.x, window.innerWidth - p.x, p.y, window.innerHeight - p.y];
  const side = sides.indexOf(Math.min(...sides));
  const x = clamp(p.x, 30, window.innerWidth - 30);
  const y = clamp(p.y, 30, window.innerHeight - 30);
  return [
    { x: -40, y },
    { x: window.innerWidth + 40, y },
    { x, y: -40 },
    { x, y: window.innerHeight + 40 },
  ][side];
}

function poolLimit() {
  return clamp(Math.round((window.innerWidth * window.innerHeight) / 90000), 6, 14);
}

function spawnHand(point) {
  const p = point ?? { x: window.innerWidth / 2, y: window.innerHeight / 2 };
  const edge = nearestEdge(p);
  const hand = new Hand(handSeq++, edge.x, edge.y);
  hands.push(hand);
  return hand;
}

function orbitHands() {
  return orbit ? orbit.items.map((item) => item.hand) : [];
}

// 找一个可用的协作者：优先已空闲且离目标近的；没有就补一个新光标从最近边缘进来。
function recruit(point, at = now()) {
  const target = resolvePoint(point);
  const pool = hands.filter((h) => !h.leaving && !h.orbit);
  const ready = pool.filter((h) => Math.max(h.free, now()) <= Math.max(at, now()) + 20);
  let chosen = null;

  if (ready.length) {
    let best = Infinity;
    for (const h of ready) {
      const dist = Math.hypot(h.pos.x - target.x, h.pos.y - target.y);
      const score = dist + Math.max(0, h.free - now()) * 0.6;
      if (score < best) {
        best = score;
        chosen = h;
      }
    }
  }

  if (!chosen && pool.length < poolLimit()) {
    chosen = spawnHand(target);
  }

  if (!chosen) {
    let earliest = Infinity;
    for (const h of pool) {
      const f = Math.max(h.free, now());
      if (f < earliest) {
        earliest = f;
        chosen = h;
      }
    }
  }

  if (!chosen && hands.length < 12) chosen = spawnHand(target);
  if (chosen) {
    chosen.idleAt = null;
    chosen.nextWanderAt = Infinity;
    chosen.exitAt = 0;
  }
  return chosen;
}

function travelDuration(dist) {
  return 90 + 95 * Math.log2(dist / 10 + 1);
}

function dragDuration(dist) {
  return clamp(180 + 80 * Math.log2(dist / 10 + 1), 260, 900);
}

function moveHand(hand, target, at = now(), tool = "arrow", bow = 0) {
  const from = hand.at;
  const p0 = resolvePoint(from);
  const p1 = resolvePoint(target);
  const dist = Math.hypot(p1.x - p0.x, p1.y - p0.y);
  const dur = travelDuration(dist);
  const t0 = Math.max(hand.free, now(), at - dur * 1.1);
  const t1 = t0 + dur;
  hand.acts.push({ t0, t1, from, to: target, tool, bow });
  hand.at = target;
  hand.free = t1;
  hand.idleAt = null;
  return t1;
}

function holdHand(hand, t0, t1, tool, down) {
  const start = Math.max(hand.free, t0);
  const end = start + Math.max(t1 - t0, 1);
  hand.acts.push({ t0: start, t1: end, from: hand.at, to: hand.at, tool, down });
  hand.free = end;
  return end;
}

function typeRecord(record, at = now(), forcedHand = null, maxDur = 1100) {
  if (!record || record.done || record.scheduled) return 0;
  record.scheduled = true;
  const startPos = () => caretPos(record, 0);
  let hand = forcedHand;
  if (hand) {
    hand.idleAt = null;
    hand.nextWanderAt = Infinity;
    hand.exitAt = 0;
  } else {
    hand = recruit(startPos, at);
  }
  if (!hand) {
    setTyped(record, record.total);
    return 0;
  }
  const arrive = moveHand(hand, startPos, at, "arrow");
  const clickEnd = holdHand(hand, arrive, arrive + 80, "ibeam", true);
  const dur = clamp(180 + record.total * 20, 240, maxDur);
  const t0 = Math.max(clickEnd, hand.free);
  const t1 = t0 + dur;
  hand.acts.push({
    t0,
    t1,
    path: (p) => caretPos(record, Math.floor(p * record.total)),
    tool: "ibeam",
    down: true,
  });
  hand.at = () => caretPos(record, record.total);
  hand.free = t1;
  drive(t0, t1, (_eased, raw) => setTyped(record, Math.floor(raw * record.total)));
  after(t1, () => setTyped(record, record.total));
  return t1;
}

// 光标移到一个点上「点一下」，按下时执行回调（用来揭示按钮 / 文案组）。
function clickReveal(point, at, onDown) {
  const hand = recruit(point, at);
  if (!hand) {
    onDown?.();
    return;
  }
  const arrive = moveHand(hand, point, at, "arrow");
  const t0 = Math.max(arrive, hand.free);
  holdHand(hand, t0, t0 + 110, "arrow", true);
  after(t0, () => onDown?.());
  return t0 + 110;
}

function exitHand(hand, t) {
  if (hand.leaving) return;
  hand.leaving = true;
  hand.idleAt = null;
  const from = { x: hand.pos.x, y: hand.pos.y };
  const to = nearestEdge(from);
  const dur = clamp(220 + Math.hypot(to.x - from.x, to.y - from.y) * 0.35, 280, 650);
  hand.acts = [{ t0: t, t1: t + dur, from, to, tool: "arrow", bow: (Math.random() < 0.5 ? -1 : 1) * 0.06 }];
  hand.at = to;
  hand.free = t + dur;
  after(t + dur + 60, () => {
    hand.el.remove();
    const idx = hands.indexOf(hand);
    if (idx >= 0) hands.splice(idx, 1);
  });
}

/* ---------- 参考线 ---------- */

function drawGuide(section, layer, horizontal, startGetter, endGetter, at) {
  const hand = recruit(startGetter, at);
  if (!hand) return;

  const line = document.createElement("i");
  line.className = horizontal ? "rv-guide rv-across" : "rv-guide";
  layer.append(line);

  const arrive = moveHand(hand, startGetter, at);
  const p0 = resolvePoint(startGetter);
  const p1 = resolvePoint(endGetter);
  const dist = Math.hypot(p1.x - p0.x, p1.y - p0.y);
  const dur = clamp(220 + 110 * Math.log2(dist / 10 + 1), 280, 780);
  const t0 = Math.max(arrive, hand.free);
  const t1 = t0 + dur;

  hand.acts.push({ t0, t1, from: startGetter, to: endGetter, tool: "cross", down: true });
  hand.at = endGetter;
  hand.free = t1;

  drive(t0, t1, () => {
    const sr = section.getBoundingClientRect();
    const s = resolvePoint(startGetter);
    const cur = hand.pos;
    if (horizontal) {
      line.style.cssText = `display:block;left:${s.x - sr.left}px;top:${s.y - sr.top}px;width:${Math.max(cur.x - s.x, 0)}px;height:1px`;
    } else {
      line.style.cssText = `display:block;left:${s.x - sr.left}px;top:${s.y - sr.top}px;width:1px;height:${Math.max(cur.y - s.y, 0)}px`;
    }
  });

  after(t1, () => {
    const sr = section.getBoundingClientRect();
    const s = resolvePoint(startGetter);
    if (horizontal) {
      line.style.cssText = `display:block;left:0;right:0;top:${s.y - sr.top}px;height:1px`;
    } else {
      line.style.cssText = `display:block;top:0;bottom:0;left:${s.x - sr.left}px;width:1px`;
    }
  });

  const leaveAt = t1 + 850;
  after(leaveAt, () => line.classList.add("rv-leaving"));
  after(leaveAt + 650, () => line.remove());
}

/* ---------- 框选目标元素 ---------- */

function drawFrame(section, layer, target, at, onDrawn) {
  const hand = recruit(() => {
    const r = target.getBoundingClientRect();
    return { x: r.left, y: r.top };
  }, at);
  if (!hand) {
    onDrawn?.(null, at);
    return;
  }

  const topLeft = () => {
    const r = target.getBoundingClientRect();
    return { x: r.left, y: r.top };
  };
  const bottomRight = () => {
    const r = target.getBoundingClientRect();
    return { x: r.right, y: r.bottom };
  };

  const arrive = moveHand(hand, topLeft, at);
  const clickEnd = holdHand(hand, arrive, arrive + 90, "cross", true);

  const dragDur = 500;
  const t0 = Math.max(clickEnd, hand.free);
  const t1 = t0 + dragDur;

  hand.acts.push({ t0, t1, from: topLeft, to: bottomRight, tool: "cross", down: true });
  hand.at = bottomRight;
  hand.free = t1;

  const frame = document.createElement("div");
  frame.className = "rv-frame";
  const badge = document.createElement("span");
  badge.className = "rv-badge";
  for (const cls of ["tl", "tr", "bl", "br"]) {
    const corner = document.createElement("i");
    corner.className = cls;
    frame.append(corner);
  }
  frame.append(badge);

  let placed = false;
  const place = (p) => {
    const sr = section.getBoundingClientRect();
    const r = target.getBoundingClientRect();
    const w = Math.max(0, r.width * p);
    const h = Math.max(0, r.height * p);
    frame.style.cssText = `left:${r.left - sr.left}px;top:${r.top - sr.top}px;width:${w}px;height:${h}px`;
    badge.textContent = `${Math.round(r.width * p)} × ${Math.round(r.height * p)}`;
    if (!placed) {
      layer.append(frame);
      placed = true;
    }
  };

  drive(t0, t1, (ep) => place(ep));
  after(t1, () => {
    place(1);
    onDrawn?.(hand, t1);
  });

  const leaveAt = t1 + 1250;
  after(leaveAt, () => frame.classList.add("rv-leaving"));
  after(leaveAt + 650, () => frame.remove());
}

/* ---------- 区块入场序列：文字由光标输入，卡片由光标框选 ---------- */

const layers = new Map();
function ensureLayer(section) {
  let layer = layers.get(section);
  if (!layer || !layer.isConnected) {
    layer = document.createElement("div");
    layer.className = "rv-layer";
    section.append(layer);
    layers.set(section, layer);
  }
  return layer;
}

// 所有会被光标「输入」的文字块。
const TYPE_SELECTOR = [
  ".kicker",
  "h1",
  "h2",
  "h3",
  "h4",
  ".lede",
  ".aside",
  ".work-tag",
  ".work-text",
  ".figure-tag",
  ".figure-label",
  ".runtime-desc",
  ".runtime-perms",
  ".runtime-metrics",
  ".theme-name",
  ".theme-body",
  ".theme-note",
  ".pv-title",
  ".pv-bubble",
  ".pv-reply",
  ".pv-code",
  ".pv-composer",
  ".code-body pre",
  ".code-foot",
  ".dl-slot",
  ".req",
  ".dl-note",
  ".foot-name",
  ".foot-tagline",
  ".foot-col a",
  ".foot-sign span",
].join(",");

function textBlockRecords(root, { topLevel = false } = {}) {
  const els = [...root.querySelectorAll(TYPE_SELECTOR)].filter((el) => {
    if (topLevel && el.closest("[data-reveal]")) return false;
    if (el.closest("[hidden]")) return false;
    return el.getClientRects().length > 0;
  });
  const kept = [];
  for (const el of els) {
    if (kept.some((parent) => parent !== el && parent.contains(el))) continue;
    kept.push(el);
  }
  return kept.map(prepareType);
}

function revealRoot(root) {
  if (!root || root.classList.contains("is-in")) return;
  document.dispatchEvent(new CustomEvent("melody:reveal", { detail: { el: root } }));
}

function centerPoint(el) {
  const r = el.getBoundingClientRect();
  return { x: r.left + r.width * 0.5, y: r.top + r.height * 0.5 };
}

function revealGatesIn(root, at = now()) {
  const gates = [...root.querySelectorAll(".rv-gate")].filter(
    (g) => !g.classList.contains("is-in"),
  );
  gates.forEach((gate, i) => {
    const target = gate.querySelector("a, button") ?? gate;
    const when = at + i * 540;
    clickReveal(
      () => centerPoint(target),
      when,
      () => gate.classList.add("is-in"),
    );
  });
}

// 把一组文字块分给 1–3 个光标，各自按顺序逐字输入。
function typeBlocks(records, at = now(), preferredHand = null) {
  const list = records.filter((r) => r && !r.done && !r.scheduled);
  if (!list.length) return at;
  const lanes = Math.min(list.length, list.length >= 5 ? 3 : list.length >= 2 ? 2 : 1);
  let end = at;
  for (let lane = 0; lane < lanes; lane++) {
    const mine = list.filter((_, i) => i % lanes === lane);
    const firstStart = () => caretPos(mine[0], 0);
    const laneAt = at + lane * 170;
    const hand =
      lane === 0 && preferredHand ? preferredHand : recruit(firstStart, laneAt);
    if (!hand) {
      mine.forEach((rec) => setTyped(rec, rec.total));
      continue;
    }
    let cur = laneAt;
    for (const rec of mine) {
      const t1 = typeRecord(rec, cur, hand, 680);
      if (!t1) break;
      cur = t1 + 80;
    }
    end = Math.max(end, cur);
  }
  return end;
}

function startHero(section) {
  const layer = ensureLayer(section);
  const wrap = section.querySelector(".wrap") ?? section;
  const cs = getComputedStyle(wrap);
  const bounds = () => {
    const r = section.getBoundingClientRect();
    return {
      top: Math.max(r.top, 0) + 3,
      bottom: Math.min(r.bottom, window.innerHeight) - 3,
      left: Math.max(r.left, 0) + 3,
      right: Math.min(r.right, window.innerWidth) - 3,
    };
  };
  const contentLeft = () =>
    wrap.getBoundingClientRect().left + parseFloat(cs.paddingLeft || "0");
  const contentRight = () =>
    wrap.getBoundingClientRect().right - parseFloat(cs.paddingRight || "0");
  const base = now();

  // 1) 参考线
  drawGuide(section, layer, false, () => ({ x: contentLeft(), y: bounds().top }), () => ({ x: contentLeft(), y: bounds().bottom }), base + 40);
  drawGuide(section, layer, false, () => ({ x: contentRight(), y: bounds().top }), () => ({ x: contentRight(), y: bounds().bottom }), base + 140);
  const heading = section.querySelector("h1, h2");
  if (heading) {
    drawGuide(section, layer, true, () => ({ x: bounds().left, y: heading.getBoundingClientRect().top }), () => ({ x: bounds().right, y: heading.getBoundingClientRect().top }), base + 80);
  }

  // 2) 首屏文案：kicker / 标题 / 导语各由一个光标逐字输入
  const copy = section.querySelector(".hero-copy");
  const records = copy ? textBlockRecords(copy) : [];
  const ats = [base + 160, base + 360, base + 800];
  records.forEach((rec, i) => {
    const at = ats[Math.min(i, ats.length - 1)];
    typeRecord(rec, at, null, i === 2 ? 1200 : 900);
  });

  // 3) 按钮组：光标移动到主按钮点一下后出现
  const actions = section.querySelector(".hero-copy .actions");
  const meta = section.querySelector(".hero-copy .hero-meta");
  const primary = actions?.querySelector(".button--ink");
  const clickAt = base + 1760;
  if (primary) {
    clickReveal(
      () => centerPoint(primary),
      clickAt,
      () => {
        actions?.classList.add("is-in");
        after(now() + 140, () => meta?.classList.add("is-in"));
      },
    );
  } else {
    after(clickAt, () => {
      actions?.classList.add("is-in");
      meta?.classList.add("is-in");
    });
  }

  // 4) 工作台窗口：先画整窗的框，画完才淡入；随后再框选内部面板
  const heroWindow = section.querySelector(".hero-window");
  const appStage = section.querySelector(".hero-window .app-stage");
  const windowAt = base + 1060;
  if (heroWindow && appStage) {
    drawFrame(section, layer, appStage, windowAt, () => {
      heroWindow.classList.add("is-in");
      const innerBase = now() + 300;
      const inner = [...section.querySelectorAll(".melody-ui .side, .melody-ui .wf-strip, .melody-ui .composer")]
        .filter((el) => {
          const r = el.getBoundingClientRect();
          return (
            r.width > 40 &&
            r.height > 30 &&
            r.left < window.innerWidth &&
            r.right > 0 &&
            r.top < window.innerHeight - 30 &&
            r.bottom > 60
          );
        })
        .slice(0, 3);
      inner.forEach((el, i) => drawFrame(section, layer, el, innerBase + i * 470));
    });
  } else {
    heroWindow?.classList.add("is-in");
  }

  // 兜底
  after(base + 10000, () => {
    heroWindow?.classList.add("is-in");
    actions?.classList.add("is-in");
    meta?.classList.add("is-in");
    records.forEach((rec) => setTyped(rec, rec.total));
  });
}

const startedSections = new Set();

function startSection(section) {
  if (startedSections.has(section)) return;
  startedSections.add(section);

  if (section.classList.contains("hero")) {
    startHero(section);
    return;
  }

  const isFoot = section.classList.contains("foot");
  const layer = ensureLayer(section);
  const base = now();

  if (!isFoot) {
    const wrap = section.querySelector(".wrap") ?? section;
    const cs = getComputedStyle(wrap);
    const bounds = () => {
      const r = section.getBoundingClientRect();
      return {
        top: Math.max(r.top, 0) + 3,
        bottom: Math.min(r.bottom, window.innerHeight) - 3,
        left: Math.max(r.left, 0) + 3,
        right: Math.min(r.right, window.innerWidth) - 3,
      };
    };
    const contentLeft = () =>
      wrap.getBoundingClientRect().left + parseFloat(cs.paddingLeft || "0");
    const contentRight = () =>
      wrap.getBoundingClientRect().right - parseFloat(cs.paddingRight || "0");

    drawGuide(section, layer, false, () => ({ x: contentLeft(), y: bounds().top }), () => ({ x: contentLeft(), y: bounds().bottom }), base + 40);
    drawGuide(section, layer, false, () => ({ x: contentRight(), y: bounds().top }), () => ({ x: contentRight(), y: bounds().bottom }), base + 140);
    const heading = section.querySelector("h1, h2");
    if (heading && !heading.closest("[data-reveal]")) {
      drawGuide(section, layer, true, () => ({ x: bounds().left, y: heading.getBoundingClientRect().top }), () => ({ x: bounds().right, y: heading.getBoundingClientRect().top }), base + 80);
    }
  }

  // 区块级文字（不在卡片里的标题 / 说明 / 注记 / 页脚文字）
  const blocks = textBlockRecords(section, { topLevel: true });
  const startAt = base + (isFoot ? 170 : 320);
  typeBlocks(blocks, startAt, null);

  if (isFoot) {
    const name = section.querySelector(".foot-name");
    after(base + 240, () => name?.classList.add("is-in"));
  }

  // 兜底
  after(base + 10000, () => {
    blocks.forEach((rec) => setTyped(rec, rec.total));
    section.querySelectorAll(".rv-gate").forEach((g) => g.classList.add("is-in"));
  });
}

// 每张卡片各自等到进入视口时：光标框选 → 画完淡入 → 同一光标 / 伙伴光标输入卡片里的文字。
const cardJobs = new Set();

function startCard(card) {
  if (cardJobs.has(card)) return;
  cardJobs.add(card);
  card.setAttribute("data-rv-hold", "");
  const section = card.closest("[data-section]") || document.querySelector("main") || document.body;
  const layer = ensureLayer(section);
  const at = now() + 110;

  drawFrame(section, layer, card, at, (hand, t1) => {
    revealRoot(card);
    const blocks = textBlockRecords(card);
    const startTyping = now() + 150;
    after(startTyping, () => {
      const end = typeBlocks(blocks, now(), hand);
      revealGatesIn(card, end + 160);
    });
    // 兜底：万一某步失败，最多 12 秒后必定显示
    after(now() + 12000, () => {
      revealRoot(card);
      blocks.forEach((rec) => setTyped(rec, rec.total));
      revealGatesIn(card, now());
    });
  });
}

/* ---------- 鼠标移动：光标绕指针旋转跟随 ---------- */

function startOrbit() {
  if (orbit) return;
  const t = now();
  const pool = hands
    .filter((h) => !h.leaving && !h.orbit && t >= h.free - 40)
    .sort(
      (a, b) =>
        Math.hypot(a.pos.x - pointer.x, a.pos.y - pointer.y) -
        Math.hypot(b.pos.x - pointer.x, b.pos.y - pointer.y),
    );
  const want = Math.min(5, Math.max(3, poolLimit() - 3));
  const picked = pool.slice(0, want);

  while (picked.length < 4 && hands.length < poolLimit()) {
    const h = spawnHand(pointer);
    h.at = { x: h.pos.x, y: h.pos.y };
    picked.push(h);
  }
  if (picked.length < 2) return;

  for (const h of picked) {
    h.acts = [];
    h.orbit = true;
    h.idleAt = null;
    h.free = t;
    h.at = { x: h.pos.x, y: h.pos.y };
  }

  orbit = {
    start: t,
    last: t,
    until: t + 4200,
    items: picked.map((hand, i) => ({
      hand,
      phase: (i / picked.length) * Math.PI * 2 + Math.random() * 0.5,
      radius: rand(28, 64),
      speed: (0.0018 + Math.random() * 0.0016) * (i % 4 === 3 ? -1 : 1),
      lag: rand(120, 360),
    })),
  };
  kick();
}

function updateOrbit(t) {
  const dt = Math.min(t - orbit.last, 50);
  orbit.last = t;
  for (const item of orbit.items) {
    const hand = item.hand;
    const ang = item.phase + item.speed * (t - orbit.start);
    const tx = pointer.x + Math.cos(ang) * item.radius;
    const ty = pointer.y + Math.sin(ang) * item.radius * 0.85;
    const c = 1 - Math.exp(-dt / item.lag);
    hand.place(
      { x: hand.pos.x + (tx - hand.pos.x) * c, y: hand.pos.y + (ty - hand.pos.y) * c },
      "arrow",
      false,
    );
    hand.paint();
    hand.free = t;
  }
}

function endOrbit(t) {
  if (!orbit) return;
  for (const item of orbit.items) {
    const hand = item.hand;
    hand.orbit = false;
    hand.idleAt = t;
    hand.nextWanderAt = t + rand(520, 1000);
    hand.exitAt = t + 2600;
    hand.free = t;
    hand.at = { x: hand.pos.x, y: hand.pos.y };
  }
  orbit = null;
  orbitCooldown = t + 2600;
}

/* ---------- 启动 ---------- */

export function initCursorReveal() {
  const root = document.documentElement;
  const cleanup = () => {
    root.removeAttribute("data-rv");
    root.classList.remove("rv-prep");
    root.classList.add("rv-ready");
  };
  if (!isEnabled() || !("IntersectionObserver" in window)) {
    cleanup();
    return false;
  }
  if (handsLayer) return true;

  handsLayer = document.createElement("div");
  handsLayer.className = "rv-hands";
  handsLayer.setAttribute("aria-hidden", "true");
  document.body.append(handsLayer);

  // 1) 先把所有会被输入的文字块挂进高亮（透明但占位），再撤掉首屏防闪隐藏。
  root.dataset.rv = "on";
  if (!supportsHighlights) root.classList.add("rv-fallback");
  const allTypeEls = [...document.querySelectorAll(TYPE_SELECTOR)].filter((el) => {
    if (el.closest("[hidden]")) return false;
    return el.getClientRects().length > 0;
  });
  allTypeEls.forEach(prepareType);
  const allCards = [...document.querySelectorAll("[data-reveal]")];
  allCards.forEach((card) => card.setAttribute("data-rv-hold", ""));
  root.classList.add("rv-ready");
  root.classList.remove("rv-prep");

  const sections = [...document.querySelectorAll("[data-section]")];
  const hero = document.querySelector(".hero[data-section]");

  window.addEventListener(
    "pointermove",
    (e) => {
      if (e.pointerType !== "mouse") return;
      pointer = { x: e.clientX, y: e.clientY };
      if (!orbit && now() > orbitCooldown) startOrbit();
    },
    { passive: true },
  );

  // 2) 区块：画参考线 + 输入区块级文字；首屏还有专门的开场序列。
  const sectionIO = new IntersectionObserver(
    (entries) => {
      for (const entry of entries) {
        if (!entry.isIntersecting) continue;
        const sec = entry.target;
        sectionIO.unobserve(sec);
        const delay = sec === hero ? 460 : 100;
        after(now() + delay, () => startSection(sec));
      }
    },
    { rootMargin: "0px 0px -10% 0px", threshold: 0.12 },
  );
  sections.forEach((sec) => sectionIO.observe(sec));

  // 3) 卡片：每一张进入视口时单独由光标框选、揭示并输入内部文字。
  const cardIO = new IntersectionObserver(
    (entries) => {
      for (const entry of entries) {
        if (!entry.isIntersecting) continue;
        const card = entry.target;
        cardIO.unobserve(card);
        after(now() + 60, () => startCard(card));
      }
    },
    { rootMargin: "0px 0px -6% 0px", threshold: 0.1 },
  );
  allCards.forEach((card) => cardIO.observe(card));

  return true;
}
