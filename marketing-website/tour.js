// The scroll tour: real screenshots as a 3D window in a landscape made of code.
// The captions are plain HTML; this file only adds the picture and moves it.
(() => {
  const tour = document.querySelector("[data-tour]");
  const reduced = window.matchMedia("(prefers-reduced-motion: reduce)");

  document.querySelectorAll("[data-clip]").forEach((button) => {
    const image = button.parentElement.querySelector("img");
    const still = image.src;
    const label = button.getAttribute("aria-label").replace("Play: ", "");
    button.hidden = false;
    button.addEventListener("click", () => {
      const play = image.src === still;
      // A new address each time restarts the recording from its first frame.
      image.src = play ? `${button.dataset.clip}?${Date.now()}` : still;
      button.textContent = play ? "Stop" : "Play";
      button.parentElement.toggleAttribute("data-playing", play);
      button.setAttribute("aria-label", `${play ? "Stop" : "Play"}: ${label}`);
    });
  });

  if (!tour || reduced.matches) return;

  const W0 = 1440, H0 = 900;
  // Each scene: screenshot, colours (sky top, sky bottom, light, near hill), then the
  // window's place: centre x and y and width as shares of the stage, and its rotation.
  // `phone` is the point of the window to centre on a narrow screen, and the width there.
  const scenes = [
    { shot: "agents", sky: ["#070b20", "#2a3f86", "#dfe9ff", "#050918"], at: [0.67, 0.64, 0.52, 14, -20, 3], phone: [720, 450, 1, 14, -16, 2] },
    { shot: "launcher", sky: ["#0d1240", "#4356c4", "#e2e6ff", "#090d2c"], at: [0.66, 0.52, 0.58, 3, -12, 0], phone: [682, 400, 1.75, 3, -8, 0], pull: "launcher" },
    { shot: "agents", sky: ["#170f45", "#8d3f9a", "#ffd8f4", "#110a2c"], at: [0.66, 0.6, 0.42, 48, 0, -28], phone: [720, 330, 0.74, 48, 0, -28], explode: true },
    { shot: "needs-input", sky: ["#331704", "#c9780f", "#fff2c0", "#1e0e03"], at: [0.655, 0.52, 0.56, 4, -14, 1], phone: [566, 450, 1.35, 4, -8, 1], pull: "ask" },
    { shot: "limits", sky: ["#04262b", "#15808a", "#d8fff8", "#03171c"], at: [0.68, 0.46, 0.58, 3, 12, 0], phone: [330, 600, 1.4, 2, 6, 0], pull: "limits" },
    { shot: "diff", sky: ["#04261f", "#249465", "#deffe8", "#031711"], at: [0.655, 0.52, 0.59, 2, -7, 0], phone: [860, 420, 1.35, 2, -4, 0] },
    { shot: "compose-search", sky: ["#06204a", "#1f78c8", "#dcefff", "#04142f"], at: [0.655, 0.55, 0.57, 4, -13, 1], phone: [786, 300, 1.75, 3, -8, 0], pull: "picker" },
    { shot: "compose-running", sky: ["#052a40", "#1587a6", "#d6f8ff", "#041b2a"], at: [0.67, 0.48, 0.6, 3, 11, 0], phone: [566, 620, 1.5, 2, 6, 0], pull: "stack" },
    { shot: "explorer", sky: ["#0f1c4d", "#4a63c9", "#e0e8ff", "#0a1233"], at: [0.63, 0.53, 0.53, 3, 10, 0], phone: [1200, 330, 1.7, 3, -8, 0], pull: "explorer" },
    { shot: "viewer-table", sky: ["#2a0d2d", "#ad4569", "#ffe0e6", "#1c081e"], at: [0.655, 0.52, 0.58, 3, -10, 0], phone: [660, 420, 1.5, 3, -6, 0] },
    { shot: "agents", sky: ["#150f3d", "#5f4cc0", "#ebe4ff", "#0e0a2a"], at: [0.695, 0.54, 0.29, 6, -8, 0], phone: [720, 450, 0.56, 6, -6, 0], fan: true },
    { shot: "agents", sky: ["#0b3a72", "#4f9fd4", "#ffffff", "#061426"], at: [0.68, 0.62, 0.44, 12, -22, 3], phone: [720, 450, 0.92, 12, -18, 3] },
  ];
  // Pieces of a screenshot that rise off the window: x, y, width, height, height above it.
  const lifts = [
    { shot: "agents", box: [4, 40, 270, 824], z: 150, tag: "Projects and agents" },
    { shot: "agents", box: [276, 76, 580, 788], z: 270, tag: "Claude Code" },
    { shot: "agents", box: [860, 76, 575, 394], z: 390, tag: "Tests" },
    { shot: "agents", box: [862, 478, 571, 386], z: 140, tag: "Codex" },
    { shot: "needs-input", box: [276, 76, 580, 788], z: 230, name: "ask" },
    { shot: "launcher", box: [476, 71, 411, 571], z: 260, name: "launcher" },
    { shot: "limits", box: [5, 622, 418, 246], z: 330, name: "limits" },
    { shot: "compose-search", box: [574, 104, 424, 276], z: 300, name: "picker" },
    { shot: "explorer", box: [1077, 38, 359, 444], z: 230, name: "explorer" },
    { shot: "compose-running", box: [277, 813, 577, 52], z: 260, name: "stack" },
  ];
  const fans = [["tokyo_night", -2], ["dracula", -1], ["synthwave_84", 1], ["github_light", 2], ["willow_dream", -3], ["gruvbox_dark", 3]];

  // Side by side needs room: narrow and upright screens get the caption above the window.
  // styles.css uses the same condition.
  const stacked = window.matchMedia("(max-width: 50rem), (max-aspect-ratio: 1/1)");
  const header = document.querySelector(".site-header");

  const lerp = (a, b, t) => a + (b - a) * t;
  const smooth = (t) => { t = Math.max(0, Math.min(1, t)); return t * t * (3 - 2 * t); };
  const parse = (hex) => [1, 3, 5].map((i) => parseInt(hex.slice(i, i + 2), 16));
  const mix = (a, b, t) => a.map((v, i) => lerp(v, b[i], t));
  const css = (c, alpha = 1) => `rgba(${c.map(Math.round)},${alpha})`;
  const make = (className, parent, tag = "div") => parent.appendChild(Object.assign(document.createElement(tag), { className }));

  scenes.forEach((scene) => { scene.sky = scene.sky.map(parse); });
  const stage = tour.querySelector(".tour-stage");
  const art = tour.querySelector(".tour-art");
  const steps = [...tour.querySelectorAll(".tour-step")];
  const back = make("", art, "canvas").getContext("2d");
  const win = make("tour-window", make("tour-world", art));
  const front = make("", art, "canvas").getContext("2d");
  if (!back || !front || steps.length !== scenes.length) return art.replaceChildren();

  // Pictures are unpacked in the background and copied to canvases before they are needed,
  // so none is decoded in the middle of a scroll. Later scenes load after the page itself.
  const files = {}, pending = [];
  const picture = (className, name, now, box = [0, 0, W0, H0], size = 1) => {
    const element = make(className, win, "canvas");
    const draw = async () => {
      const image = await (files[name] ??= (async () => {
        const img = Object.assign(new Image(), { src: `./assets/${name}.webp` });
        await img.decode();
        return img;
      })());
      const unit = image.naturalWidth / W0, [x, y, w, h] = box.map((v) => v * unit);
      element.width = Math.round(w * size);
      element.height = Math.round(h * size);
      element.getContext("2d").drawImage(image, x, y, w, h, 0, 0, element.width, element.height);
    };
    const start = () => draw().catch(() => {});
    if (now) start(); else pending.push(start);
    return element;
  };
  // Hidden pieces leave the page's layers completely instead of being drawn at zero opacity.
  const fade = (element, value) => {
    element.style.visibility = value > 0.002 ? "visible" : "hidden";
    element.style.opacity = value;
  };
  const rail = make("tour-rail", art);
  const marks = scenes.map(() => make("", make("", rail, "i"), "b").parentElement);
  const names = [...new Set(scenes.map((s) => s.shot))];
  const fanCards = fans.map(([theme, place]) => {
    return { element: picture("tour-fan", `theme-${theme}`, false, undefined, 0.75), place };
  });
  const shots = Object.fromEntries(names.map((name, i) => {
    return [name, picture("tour-shot", name, i === 0, undefined, stacked.matches ? 0.75 : 1)];
  }));
  const dim = make("tour-dim", win);
  lifts.forEach((lift) => {
    const [x, y, w, h] = lift.box;
    lift.element = picture(`tour-lift${lift.name === "ask" ? " is-alert" : ""}`, lift.shot, false, lift.box);
    Object.assign(lift.element.style, { left: `${x}px`, top: `${y}px`, width: `${w}px`, height: `${h}px` });
    if (lift.tag) {
      lift.anchor = make("tour-anchor", win, "u");
      Object.assign(lift.anchor.style, { left: `${x + w / 2}px`, top: `${y}px` });
      lift.label = make("tour-tag", art, "span");
      lift.label.textContent = lift.tag;
    }
  });
  const loadRest = async () => {
    for (const load of pending.splice(0)) await load();
  };
  if (document.readyState === "complete") loadRest();
  else window.addEventListener("load", loadRest, { once: true });

  let clear = 0, captions = [], width, height, hills, stars, position = 0, goal = 0, running = false, current = -1;

  function resize() {
    width = stage.clientWidth;
    height = stage.clientHeight;
    for (const c of [back, front]) {
      c.canvas.width = width;
      c.canvas.height = height;
    }
    const copies = steps.map((step) => step.querySelector(".tour-copy"));
    clear = copies[0].offsetLeft + copies[0].offsetWidth + 24;
    captions = copies.map((copy) => copy.offsetTop + copy.offsetHeight);
    let seed = 7;
    const random = () => (seed = (seed * 16807) % 2147483647) / 2147483647;
    // Three ridges, each filled with rows of short bars like code seen from far away.
    hills = [0, 1, 2].map((n) => {
      const span = Math.max(width, 820) * (1.25 + n * 0.35);
      const row = [9, 11, 14][n], base = height * [0.66, 0.78, 0.93][n], swing = height * [0.14, 0.1, 0.06][n];
      const phase = random() * 9, waves = [2.1, 2.8, 2.2][n], bars = [];
      const ridge = (x) => base - swing * (0.55 * Math.sin((x / span) * 6.28 * waves + phase)
        + 0.3 * Math.sin((x / span) * 14.5 * waves + phase * 2) + 0.15 * Math.sin((x / span) * 31 + phase));
      for (let y = height * 0.45; y < height + row; y += row) {
        for (let x = -20; x < span;) {
          const w = 12 + random() * random() * 110;
          if (y > ridge(x + w / 2)) bars.push([x, y, w, row * 0.56, random()]);
          x += w + row * 0.7;
        }
      }
      const strip = document.createElement("canvas"), top = Math.floor(height * 0.45);
      strip.width = Math.ceil(span);
      strip.height = Math.ceil(height * 1.15 - top);
      const c = strip.getContext("2d");
      c.fillStyle = "#fff";
      for (const [x, y, w, h, tone] of bars) {
        c.globalAlpha = 0.035 + tone * tone * 0.13;
        c.fillRect(x, y - top, w, h);
      }
      return { strip, top, span, ridge };
    });
    stars = Array.from({ length: 90 }, () => [random() * width, random() * height * 0.6, random()]);
  }

  function drawHill(c, n, colours, drop) {
    const [, bottom, , near] = colours, hill = hills[n], shift = -(hill.span - width) * position;
    c.fillStyle = css(mix(bottom, near, [0.45, 0.75, 1][n]));
    c.beginPath();
    c.moveTo(0, height + 2);
    for (let x = 0; x <= width + 12; x += 12) c.lineTo(x, hill.ridge(x - shift) + drop);
    c.lineTo(width + 12, height + 2);
    c.fill();
    c.drawImage(hill.strip, shift, hill.top + drop);
  }

  function paint() {
    const last = scenes.length - 1, place = position * last;
    const i = Math.min(last - 1, Math.floor(place)), k = smooth((place - i - 0.14) / 0.72);
    const from = scenes[i], to = scenes[i + 1];
    const weight = (test) => (test(from) ? 1 - k : 0) + (test(to) ? k : 0);
    const colours = from.sky.map((c, n) => mix(c, to.sky[n], k));
    const wide = !stacked.matches;
    const pose = (s) => {
      if (wide) {
        // Start to the right of the caption and stay inside the stage.
        const span = W0 * (s.fan ? 2.1 : s.explode ? 1.15 : 1.07);
        const scale = Math.min((s.at[2] * width) / W0, (0.74 * height) / H0, (width * 0.97 - clear) / span);
        return [Math.min(Math.max(s.at[0] * width, clear + (scale * span) / 2), width * 0.97 - (scale * span) / 2), s.at[1] * height + 20, scale, ...s.at.slice(3)];
      }
      // Below the caption, however tall it is: the window's top edge and the piece in focus
      // must both fit between the caption and the Skip button.
      const [fx, fy, share, ...turn] = s.phone, top = captions[scenes.indexOf(s)] + 14;
      const pull = lifts.find((lift) => lift.name && lift.name === s.pull)?.box;
      const below = pull ? (pull[1] + pull[3] - fy) * 1.3 : s.explode ? 420 : 180;
      const scale = Math.min((share * width) / W0, (height - 70 - top) / (fy * 1.08 + below));
      const y = Math.min(Math.max(height * 0.68, top + fy * 1.08 * scale), height - 70 - below * scale);
      return [width / 2 - (fx - W0 / 2) * scale, y - (fy - H0 / 2) * scale, scale, ...turn];
    };
    const target = pose(to), [cx, cy, scale, rx, ry, rz] = pose(from).map((v, n) => lerp(v, target[n], k));

    let g = back.createLinearGradient(0, 0, 0, height * 0.85);
    g.addColorStop(0, css(colours[0]));
    g.addColorStop(1, css(colours[1]));
    back.fillStyle = g;
    back.fillRect(0, 0, width, height);
    for (const [x, y, size] of stars) {
      if (!wide && y < height * 0.42) continue;
      back.fillStyle = css(colours[2], 0.12 + size * 0.3);
      back.fillRect(x, y, size * 5 + 2, 2);
    }
    const gx = wide ? cx : width / 2, gy = wide ? cy : height * 0.66;
    g = back.createRadialGradient(gx, gy, 0, gx, gy, width * 0.5);
    g.addColorStop(0, css(colours[2], 0.55));
    g.addColorStop(1, css(colours[2], 0));
    back.fillStyle = g;
    back.fillRect(0, 0, width, height);
    drawHill(back, 0, colours, 0);
    drawHill(back, 1, colours, 0);
    // The window lights the code on the hills around it.
    g = back.createRadialGradient(gx, height * 0.86, 0, gx, height * 0.86, width * 0.42);
    g.addColorStop(0, css(colours[2], 0.22));
    g.addColorStop(1, css(colours[2], 0));
    back.fillStyle = g;
    back.fillRect(0, height * 0.4, width, height * 0.6);
    front.clearRect(0, 0, width, height);
    drawHill(front, 2, colours, height * 0.14 * (1 - weight((s) => s === scenes[0] || s === scenes[last])));

    // A slight turn keeps the window alive while a scene is held.
    const sway = Math.sin(place * 2 * Math.PI) * 1.6;
    win.style.transform = `translate(${cx - W0 / 2}px,${cy - H0 / 2}px) scale(${scale}) rotateX(${rx}deg) rotateY(${ry + sway}deg) rotateZ(${rz}deg)`;
    // The next screenshot fades in over the current one while the window is moving.
    const change = from.shot === to.shot ? 0 : smooth((k - 0.3) / 0.4);
    for (const name of names) {
      const above = name === to.shot && change > 0;
      fade(shots[name], above ? change : name === from.shot && change < 1 ? 1 : 0);
      shots[name].style.zIndex = above ? 1 : 0;
    }
    const explode = weight((s) => s.explode), fan = weight((s) => s.fan), pulled = weight((s) => s.pull);
    fade(dim, Math.max(explode * 0.82, pulled * 0.3));
    dim.style.zIndex = 2;
    for (const lift of lifts) {
      const amount = lift.name ? weight((s) => s.pull === lift.name) : explode;
      fade(lift.element, smooth(lift.name ? (amount - 0.7) / 0.3 : amount * 5));
      lift.element.style.zIndex = 3;
      lift.element.style.transform = `translateZ(${lift.z * amount}px)`;
      if (lift.anchor) lift.anchor.style.transform = lift.element.style.transform;
    }
    // One after another, so six pictures never start in the same frame.
    fanCards.forEach(({ element, place: slot }, n) => {
      const far = Math.abs(slot);
      fade(element, smooth(fan * 3 - 0.3 - n * 0.33));
      element.style.transform = `translate3d(${slot * 330 * fan}px,${far * 26 * fan}px,${-far * 210 * fan - 2}px) rotateY(${-slot * 9 * fan}deg)`;
    });
    const shown = smooth(explode * 3 - 2);
    const box = shown ? stage.getBoundingClientRect() : null;
    for (const { anchor, label } of lifts) {
      if (!label) continue;
      label.style.opacity = shown;
      if (!shown) continue;
      const at = anchor.getBoundingClientRect(), [w, h] = label.size ??= [label.offsetWidth, label.offsetHeight];
      label.style.transform = `translate(${Math.max(8, Math.min(width - w - 8, at.left - box.left - w / 2))}px,${at.top - box.top - h / 2}px)`;
    }

    marks.forEach((mark, n) => {
      const fill = Math.max(0, Math.min(1, place - n + 1));
      if (mark.fill !== fill) mark.firstChild.style.transform = `scaleX(${mark.fill = fill})`;
    });
    const now = Math.round(place);
    if (now !== current) {
      steps[current]?.classList.remove("is-current");
      steps[now].classList.add("is-current");
      current = now;
    }
  }

  function read() {
    const box = tour.getBoundingClientRect();
    const travel = box.height - height;
    header?.toggleAttribute("data-over-tour", box.top <= header.offsetHeight && box.bottom >= height - 2);
    goal = travel > 0 ? Math.max(0, Math.min(1, -box.top / travel)) : 0;
  }
  let before = 0;
  function frame(now) {
    // Follow the scroll at the same speed on 60, 120 and 144 Hz screens.
    const wait = Math.min(50, before ? now - before : 16), gap = goal - position;
    before = now;
    // After a jump down the page (a header link) there is nothing to animate.
    position = Math.abs(gap) < 0.00005 || Math.abs(gap) > 0.4 ? goal : position + gap * (1 - Math.exp(-wait / 130));
    paint();
    running = position !== goal;
    if (running) requestAnimationFrame(frame);
    else before = 0;
  }
  function update() {
    read();
    if (!running && goal !== position) {
      running = true;
      requestAnimationFrame(frame);
    }
  }

  tour.setAttribute("data-enhanced", "");
  resize();
  read();
  position = goal;
  paint();
  // Only later changes fade; otherwise every caption would show at once while the page opens.
  requestAnimationFrame(() => requestAnimationFrame(() => tour.setAttribute("data-ready", "")));
  window.addEventListener("scroll", update, { passive: true });
  document.fonts?.ready.then(() => { resize(); paint(); });
  window.addEventListener("resize", () => {
    // Phones also report a resize when the address bar slides away; the stage keeps its size then.
    if (stage.clientWidth !== width || stage.clientHeight !== height) resize();
    read();
    position = goal;
    paint();
  });
  // Tabbing to a link in a caption brings its scene into view.
  steps.forEach((step, n) => step.addEventListener("focusin", () => {
    if (n !== current) window.scrollTo(0, tour.offsetTop + (n / (steps.length - 1)) * (tour.offsetHeight - height));
  }));
  // If this address points further down the page, the tour's new height moved the target.
  if (window.location.hash) document.getElementById(window.location.hash.slice(1))?.scrollIntoView();
})();
