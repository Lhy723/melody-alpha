// Melody Alpha 官网：主题切换、滚动露出、数字计数、主题预览与示例标签页。
import { initCursorReveal } from "./cursor-reveal.js";

const root = document.documentElement;
const reduceMotion = window.matchMedia("(prefers-reduced-motion: reduce)");

/* ---------- 日间 / 夜间 ---------- */
const themeBtn = document.querySelector(".light");

function syncThemeButton() {
  const night = root.dataset.theme === "night";
  if (themeBtn) {
    const label = night ? "切换到日间" : "切换到夜间";
    themeBtn.setAttribute("aria-label", label);
    themeBtn.title = label;
  }
  const meta = document.querySelector('meta[name="theme-color"]');
  if (meta) meta.setAttribute("content", night ? "#000000" : "#f7f6f1");
}

syncThemeButton();
themeBtn?.addEventListener("click", () => {
  const next = root.dataset.theme === "night" ? "day" : "night";
  root.dataset.theme = next;
  try {
    localStorage.setItem("melody-theme", next);
  } catch {
    /* 隐私模式下忽略 */
  }
  syncThemeButton();
});

/* ---------- 顶栏滚动态 ---------- */
const bar = document.querySelector(".bar");
function onScroll() {
  bar?.classList.toggle("is-scrolled", window.scrollY > 8);
}
onScroll();
window.addEventListener("scroll", onScroll, { passive: true });

/* ---------- 滚动露出与数字计数 ---------- */
function animateCount(el) {
  const target = Number.parseFloat(el.dataset.count || "");
  const decimals = Number.parseInt(el.dataset.decimals || "0", 10);
  if (!Number.isFinite(target)) return;
  if (reduceMotion.matches) {
    el.textContent = target.toFixed(decimals);
    return;
  }
  const duration = 1100;
  const start = performance.now();
  const step = (now) => {
    const t = Math.min(1, (now - start) / duration);
    const eased = 1 - Math.pow(1 - t, 3);
    el.textContent = (target * eased).toFixed(decimals);
    if (t < 1) {
      requestAnimationFrame(step);
    } else {
      el.textContent = target.toFixed(decimals);
    }
  };
  requestAnimationFrame(step);
}

const revealEls = [...document.querySelectorAll("[data-reveal]")];

function revealEl(el) {
  if (!el || el.classList.contains("is-in")) return;
  el.classList.add("is-in");
  el.querySelectorAll("[data-count]").forEach((counter) => {
    if (counter.dataset.done) return;
    counter.dataset.done = "1";
    animateCount(counter);
  });
}

// 协作光标画完框后，通过事件通知这里揭示对应卡片。
document.addEventListener("melody:reveal", (event) => {
  if (event.detail?.el) revealEl(event.detail.el);
});

// 桌面端由协作光标完全接管露出节奏：每张卡片等光标框选画完后通过 melody:reveal 事件揭示。
// 移动端 / 触屏 / 减弱动态效果下退回普通滚动淡入。
const cursorRevealOn = initCursorReveal();

if (!cursorRevealOn) {
  if ("IntersectionObserver" in window && revealEls.length) {
    const io = new IntersectionObserver(
      (entries) => {
        for (const entry of entries) {
          if (!entry.isIntersecting) continue;
          const el = entry.target;
          io.unobserve(el);
          revealEl(el);
        }
      },
      { rootMargin: "0px 0px -8% 0px", threshold: 0.12 },
    );
    revealEls.forEach((el) => io.observe(el));
  } else {
    revealEls.forEach(revealEl);
  }
}

/* ---------- 外观预设预览与自动轮播 ---------- */
const show = document.querySelector("[data-themes]");
if (show) {
  const items = [...show.querySelectorAll(".theme-item")];
  const preview = show.querySelector("[data-theme-preview]");
  let index = 0;
  let timer = null;
  let userLocked = false;

  const stop = () => {
    if (timer) {
      clearInterval(timer);
      timer = null;
    }
  };

  const select = (i, fromUser) => {
    index = (i + items.length) % items.length;
    items.forEach((btn, j) => {
      const on = j === index;
      btn.classList.toggle("on", on);
      btn.setAttribute("aria-pressed", on ? "true" : "false");
    });
    if (preview) preview.dataset.palette = items[index].dataset.palette;
    show.classList.remove("is-cycling");
    if (!reduceMotion.matches) {
      // 重排一次，让进度条动画从头播放
      void show.offsetWidth;
      show.classList.add("is-cycling");
    }
    if (fromUser) {
      userLocked = true;
      stop();
    }
  };

  const start = () => {
    if (timer || userLocked || reduceMotion.matches) return;
    timer = setInterval(() => select(index + 1, false), 4200);
  };

  items.forEach((btn, i) => btn.addEventListener("click", () => select(i, true)));

  if ("IntersectionObserver" in window) {
    const io = new IntersectionObserver(
      (entries) => {
        for (const entry of entries) {
          if (entry.isIntersecting) start();
          else stop();
        }
      },
      { threshold: 0.3 },
    );
    io.observe(show);
  } else {
    start();
  }

  show.addEventListener("mouseenter", stop);
  show.addEventListener("mouseleave", start);
  select(0, false);
}

/* ---------- 插件示例代码标签页 ---------- */
document.querySelectorAll(".code-card").forEach((card) => {
  const tabs = [...card.querySelectorAll(".code-tab")];
  const panes = [...card.querySelectorAll(".code-pane")];
  tabs.forEach((tab) => {
    tab.addEventListener("click", () => {
      tabs.forEach((t) => t.classList.toggle("on", t === tab));
      panes.forEach((pane) => {
        pane.hidden = pane.dataset.pane !== tab.dataset.pane;
      });
    });
  });
});

/* ---------- 首屏工作台视图切换 ---------- */
const viewTabs = [...document.querySelectorAll(".view-tab")];
const appViews = [...document.querySelectorAll(".app-view")];
viewTabs.forEach((tab) => {
  tab.addEventListener("click", () => {
    viewTabs.forEach((t) => t.classList.toggle("on", t === tab));
    appViews.forEach((view) => {
      view.hidden = view.dataset.view !== tab.dataset.view;
    });
  });
});

