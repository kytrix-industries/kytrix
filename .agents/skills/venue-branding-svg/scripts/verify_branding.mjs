import { spawnSync } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { pathToFileURL } from 'node:url';

const ROOT = path.resolve(import.meta.dirname, '..', '..', '..', '..');
const BRANDING_DIR = path.join(ROOT, 'crates', 'ui', 'assets', 'branding');
const PHOSPHOR_DIR = path.join(ROOT, 'crates', 'ui', 'assets', 'phosphor-icons', 'assets', 'regular');
const EXPECTED_OPEN = '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="currentColor"><path d="';
const EXPECTED_CLOSE = '"/></svg>';
const BRAND_TINTS = {
  binance: '#F3BA2F',
  okx: '#F5F7FA',
  hyperliquid: '#97FCE4',
  longbridge: '#00D8A6',
  polymarket: '#2E5CFF',
};

function parseArgs(argv) {
  const opts = { overlays: {}, outHtml: null, outPng: null, dir: BRANDING_DIR };
  for (let i = 0; i < argv.length; i++) {
    const a = argv[i];
    if (a === '--overlay' && argv[i + 1]) {
      const pair = argv[++i];
      const eq = pair.indexOf('=');
      if (eq > 0) {
        opts.overlays[pair.slice(0, eq)] = path.resolve(pair.slice(eq + 1));
      }
    } else if (a === '--out-html' && argv[i + 1]) {
      opts.outHtml = path.resolve(argv[++i]);
    } else if (a === '--out-png' && argv[i + 1]) {
      opts.outPng = path.resolve(argv[++i]);
    } else if (a === '--dir' && argv[i + 1]) {
      opts.dir = path.resolve(argv[++i]);
    }
  }
  return opts;
}

function extractPathCoords(d) {
  const tokens = d.match(/[a-zA-Z]|[-+]?(?:\d*\.\d+|\d+\.?)(?:[eE][-+]?\d+)?/g) || [];
  let cmd = '';
  let idx = 0;
  let cx = 0;
  let cy = 0;
  let sx = 0;
  let sy = 0;
  let minX = Infinity;
  let maxX = -Infinity;
  let minY = Infinity;
  let maxY = -Infinity;
  const record = (x, y) => {
    if (x < minX) minX = x;
    if (x > maxX) maxX = x;
    if (y < minY) minY = y;
    if (y > maxY) maxY = y;
  };
  const num = () => parseFloat(tokens[idx++]);
  while (idx < tokens.length) {
    if (/^[a-zA-Z]$/.test(tokens[idx])) {
      cmd = tokens[idx++];
      if (cmd === 'Z' || cmd === 'z') {
        cx = sx;
        cy = sy;
      }
      continue;
    }
    if (cmd === 'M' || cmd === 'L') {
      cx = num();
      cy = num();
      if (cmd === 'M') {
        sx = cx;
        sy = cy;
        cmd = 'L';
      }
      record(cx, cy);
    } else if (cmd === 'm' || cmd === 'l') {
      cx += num();
      cy += num();
      if (cmd === 'm') {
        sx = cx;
        sy = cy;
        cmd = 'l';
      }
      record(cx, cy);
    } else if (cmd === 'H') {
      cx = num();
      record(cx, cy);
    } else if (cmd === 'h') {
      cx += num();
      record(cx, cy);
    } else if (cmd === 'V') {
      cy = num();
      record(cx, cy);
    } else if (cmd === 'v') {
      cy += num();
      record(cx, cy);
    } else if (cmd === 'C') {
      const x1 = num();
      const y1 = num();
      const x2 = num();
      const y2 = num();
      cx = num();
      cy = num();
      record(x1, y1);
      record(x2, y2);
      record(cx, cy);
    } else if (cmd === 'c') {
      const x1 = cx + num();
      const y1 = cy + num();
      const x2 = cx + num();
      const y2 = cy + num();
      cx += num();
      cy += num();
      record(x1, y1);
      record(x2, y2);
      record(cx, cy);
    } else if (cmd === 'Q' || cmd === 'S') {
      const x1 = num();
      const y1 = num();
      cx = num();
      cy = num();
      record(x1, y1);
      record(cx, cy);
    } else if (cmd === 'q' || cmd === 's') {
      const x1 = cx + num();
      const y1 = cy + num();
      cx += num();
      cy += num();
      record(x1, y1);
      record(cx, cy);
    } else if (cmd === 'A' || cmd === 'a') {
      num();
      num();
      num();
      num();
      num();
      if (cmd === 'A') {
        cx = num();
        cy = num();
      } else {
        cx += num();
        cy += num();
      }
      record(cx, cy);
    } else {
      idx++;
    }
  }
  return { minX, maxX, minY, maxY };
}

function auditSvg(fileName, raw) {
  const errors = [];
  const warnings = [];
  if (!/^[a-z0-9-]+\.svg$/.test(fileName)) {
    errors.push(`filename must match ^[a-z0-9-]+\\.svg$: ${fileName}`);
  }
  const trimmed = raw.trim();
  if (trimmed.includes('<!--')) {
    errors.push('XML comments are forbidden');
  }
  if (!trimmed.startsWith(EXPECTED_OPEN) || !trimmed.endsWith(EXPECTED_CLOSE)) {
    errors.push('must match exact Phosphor-aligned single-path template with viewBox="0 0 16 16" fill="currentColor"');
  }
  const inner = trimmed.startsWith(EXPECTED_OPEN) && trimmed.endsWith(EXPECTED_CLOSE)
    ? trimmed.slice(EXPECTED_OPEN.length, trimmed.length - EXPECTED_CLOSE.length)
    : '';
  if (inner.includes('<') || inner.includes('"')) {
    errors.push('only a single bare <path d="..."/> is permitted inside <svg>');
  }
  const box = inner ? extractPathCoords(inner) : { minX: NaN, maxX: NaN, minY: NaN, maxY: NaN };
  if (Number.isFinite(box.minX)) {
    if (box.minX < 0 || box.minY < 0 || box.maxX > 16 || box.maxY > 16) {
      errors.push(`coordinates clip 16x16 viewport: [${box.minX}, ${box.minY}]..[${box.maxX}, ${box.maxY}]`);
    } else if (box.minX < 0.5 || box.minY < 0.5 || box.maxX > 15.5 || box.maxY > 15.5) {
      warnings.push(`tight margin (<0.5px): [${box.minX.toFixed(2)}, ${box.minY.toFixed(2)}]..[${box.maxX.toFixed(2)}, ${box.maxY.toFixed(2)}]`);
    }
  } else {
    errors.push('empty or unparseable path data');
  }
  return { fileName, id: fileName.replace(/\.svg$/, ''), svg: trimmed, box, errors, warnings };
}

function findBrowser() {
  const candidates = process.platform === 'win32'
    ? [
        'C:\\Program Files\\Google\\Chrome\\Application\\chrome.exe',
        'C:\\Program Files (x86)\\Google\\Chrome\\Application\\chrome.exe',
        'C:\\Program Files (x86)\\Microsoft\\Edge\\Application\\msedge.exe',
        'C:\\Program Files\\Microsoft\\Edge\\Application\\msedge.exe',
      ]
    : process.platform === 'darwin'
      ? [
          '/Applications/Google Chrome.app/Contents/MacOS/Google Chrome',
          '/Applications/Chromium.app/Contents/MacOS/Chromium',
          '/Applications/Microsoft Edge.app/Contents/MacOS/Microsoft Edge',
        ]
      : ['google-chrome', 'chromium', 'chromium-browser', 'microsoft-edge'];

  for (const c of candidates) {
    if (path.isAbsolute(c)) {
      if (fs.existsSync(c)) return c;
    } else {
      const r = spawnSync('which', [c], { encoding: 'utf8' });
      if (r.status === 0 && r.stdout.trim()) return r.stdout.trim();
    }
  }
  return null;
}

function sizeSvg(svg, px, color) {
  const colored = color ? svg.replace('fill="currentColor"', `fill="${color}"`) : svg;
  return colored.replace('<svg ', `<svg width="${px}" height="${px}" `);
}

function buildHtml(items, overlays) {
  const phosphor = ['globe', 'wallet', 'flame', 'stack']
    .map((n) => ({
      name: n,
      svg: fs.readFileSync(path.join(PHOSPHOR_DIR, `${n}.svg`), 'utf8').trim(),
    }));

  const cols = Math.min(Math.max(items.length, 1), 6);
  const b64 = (p) => `data:image/png;base64,${fs.readFileSync(p).toString('base64')}`;

  return `<!doctype html>
<html>
<head>
<meta charset="utf-8" />
<style>
  * { box-sizing: border-box; }
  body { margin: 0; padding: 26px; background: #f8f9fb; font-family: -apple-system, BlinkMacSystemFont, "Segoe UI", sans-serif; color: #111827; width: 1240px; }
  h1 { margin: 0 0 4px; font-size: 19px; font-weight: 700; }
  .sub { margin: 0 0 18px; font-size: 12px; color: #6b7280; }
  .section { background: #fff; border: 1px solid #e5e7eb; border-radius: 12px; padding: 16px 20px; margin-bottom: 16px; }
  .section-title { font-size: 12px; font-weight: 600; color: #374151; margin: 0 0 14px; text-transform: uppercase; letter-spacing: 0.04em; }
  .grid { display: grid; grid-template-columns: repeat(${cols}, 1fr); gap: 16px; }
  .card { display: flex; flex-direction: column; align-items: center; gap: 8px; }
  .label { font-size: 12px; font-weight: 600; color: #111827; }
  .meta { font-size: 11px; color: #6b7280; font-family: ui-monospace, Consolas, monospace; }
  .pair { display: flex; gap: 8px; align-items: center; }
  .grid-box { position: relative; width: 128px; height: 128px; border: 1px solid #d4d8e0; border-radius: 8px; background: linear-gradient(to right, rgba(0,0,0,0.05) 1px, transparent 1px) 0 0 / 8px 8px, linear-gradient(to bottom, rgba(0,0,0,0.05) 1px, transparent 1px) 0 0 / 8px 8px, #fff; }
  .safe-box { position: absolute; left: 8px; top: 8px; width: 112px; height: 112px; border: 1px dashed rgba(37,99,235,0.42); pointer-events: none; }
  .overlay-box { position: relative; width: 128px; height: 128px; border: 1px solid #d4d8e0; border-radius: 8px; background: repeating-conic-gradient(#eee 0% 25%, #fff 0% 50%) 50% / 12px 12px; overflow: hidden; }
  .overlay-box img { position: absolute; inset: 8px; width: 112px; height: 112px; object-fit: contain; opacity: 0.85; }
  .lineup-row { display: flex; align-items: center; gap: 24px; padding: 12px 16px; border-radius: 10px; margin-bottom: 8px; }
  .lineup-row.light { background: #fff; border: 1px solid #e5e7eb; color: #111827; }
  .lineup-row.dark { background: #0f1218; border: 1px solid #1f2430; color: #e5e7eb; }
  .sz-tag { width: 82px; font-size: 11px; font-family: ui-monospace, Consolas, monospace; opacity: 0.7; flex-shrink: 0; }
  .icons-strip { display: flex; align-items: center; gap: 18px; flex-wrap: wrap; }
  .icon-cell { display: inline-flex; align-items: center; justify-content: center; border-radius: 4px; outline: 1px dashed rgba(128,128,128,0.28); }
  .ui-pill { display: inline-flex; align-items: center; gap: 6px; padding: 5px 10px; border-radius: 6px; font-size: 12px; font-weight: 500; }
  .ui-pill.dark { background: #191d26; border: 1px solid #282e3c; color: #e5e7eb; }
  .ui-pill.light { background: #f3f4f6; border: 1px solid #e5e7eb; color: #1f2937; }
  canvas.pixelated { image-rendering: pixelated; border: 1px solid #d4d8e0; border-radius: 6px; background: #fff; }
</style>
</head>
<body>
  <h1>Kytrix Venue Branding SVGs — 16×16 Visual & Contract Audit</h1>
  <p class="sub">viewBox="0 0 16 16" · fill="currentColor" · single &lt;path&gt; · Blue dashed box = 14×14 nominal optical safe area</p>

  <div class="section">
    <div class="section-title">1. Geometry &amp; Safe Area Grid (128px)</div>
    <div class="grid">
      ${items.map((it) => {
        const w = (it.box.maxX - it.box.minX).toFixed(2);
        const h = (it.box.maxY - it.box.minY).toFixed(2);
        const ov = overlays[it.id] && fs.existsSync(overlays[it.id])
          ? `<div class="overlay-box"><img src="${b64(overlays[it.id])}" /><div style="position:absolute;inset:0;">${sizeSvg(it.svg, 128, 'rgba(255,30,60,0.48)')}</div></div>`
          : '';
        return `<div class="card">
          <div class="label">${it.id} <span class="meta">(${it.svg.length}B)</span></div>
          <div class="grid-box"><div class="safe-box"></div><div style="position:absolute;inset:0;">${sizeSvg(it.svg, 128, '#000000')}</div></div>
          ${ov}
          <div class="meta">box: ${w}×${h}</div>
        </div>`;
      }).join('')}
    </div>
  </div>

  <div class="section">
    <div class="section-title">2. Optical Size &amp; Weight Parity (vs Phosphor Regular)</div>
    ${[16, 20, 24, 32, 48].map((sz) => `
      <div class="lineup-row light">
        <div class="sz-tag">${sz}px · light</div>
        <div class="icons-strip">
          ${items.map((it) => `<span class="icon-cell" style="width:${sz}px;height:${sz}px;">${sizeSvg(it.svg, sz, '#000000')}</span>`).join('')}
          <span style="width:1px;height:${sz}px;background:#e5e7eb;margin:0 4px;"></span>
          ${phosphor.map((p) => `<span class="icon-cell" style="width:${sz}px;height:${sz}px;">${sizeSvg(p.svg, sz, '#000000')}</span>`).join('')}
        </div>
      </div>
    `).join('')}
    <div class="lineup-row dark">
      <div class="sz-tag">16px · dark</div>
      <div class="icons-strip">
        ${items.map((it) => `<span style="width:16px;height:16px;display:inline-flex;">${sizeSvg(it.svg, 16, '#E5E7EB')}</span>`).join('')}
        <span style="width:1px;height:16px;background:#2a3040;margin:0 4px;"></span>
        ${items.map((it) => `<span style="width:16px;height:16px;display:inline-flex;">${sizeSvg(it.svg, 16, BRAND_TINTS[it.id] || '#60A5FA')}</span>`).join('')}
        <span style="width:1px;height:16px;background:#2a3040;margin:0 4px;"></span>
        ${items.map((it) => `<span style="width:24px;height:24px;display:inline-flex;">${sizeSvg(it.svg, 24, BRAND_TINTS[it.id] || '#60A5FA')}</span>`).join('')}
      </div>
    </div>
    <div class="lineup-row dark">
      <div class="sz-tag">UI pills</div>
      <div class="icons-strip" style="gap:10px;">
        ${items.map((it) => `<span class="ui-pill dark">${sizeSvg(it.svg, 16, BRAND_TINTS[it.id] || '#60A5FA')}<span>${it.id}</span></span>`).join('')}
        <span class="ui-pill dark">${sizeSvg(phosphor[0].svg, 16, '#9CA3AF')}<span>markets</span></span>
      </div>
    </div>
    <div class="lineup-row light">
      <div class="sz-tag">UI pills</div>
      <div class="icons-strip" style="gap:10px;">
        ${items.map((it) => `<span class="ui-pill light">${sizeSvg(it.svg, 16, '#1F2937')}<span>${it.id}</span></span>`).join('')}
        <span class="ui-pill light">${sizeSvg(phosphor[0].svg, 16, '#4B5563')}<span>markets</span></span>
      </div>
    </div>
  </div>

  <div class="section">
    <div class="section-title">3. True 1x (16×16) &amp; 2x HiDPI (32×32) Raster Inspection (6× Pixelated)</div>
    <div class="grid" id="raster-grid"></div>
  </div>

  <script>
    const items = ${JSON.stringify(items.map((it) => ({ id: it.id, svg: it.svg })))};
    const grid = document.getElementById('raster-grid');
    items.forEach((it) => {
      const card = document.createElement('div');
      card.className = 'card';
      card.innerHTML = '<div class="label">' + it.id + '</div>';
      const row = document.createElement('div');
      row.className = 'pair';
      [16, 32].forEach((sz) => {
        const wrap = document.createElement('div');
        wrap.style.textAlign = 'center';
        const c = document.createElement('canvas');
        c.width = sz;
        c.height = sz;
        c.style.width = '96px';
        c.style.height = '96px';
        c.className = 'pixelated';
        const ctx = c.getContext('2d');
        const img = new Image();
        const sized = it.svg
          .replace('fill="currentColor"', 'fill="#000000"')
          .replace('<svg ', '<svg width="' + sz + '" height="' + sz + '" ');
        const url = URL.createObjectURL(new Blob([sized], { type: 'image/svg+xml' }));
        img.onload = () => {
          ctx.drawImage(img, 0, 0, sz, sz);
          URL.revokeObjectURL(url);
        };
        img.src = url;
        const cap = document.createElement('div');
        cap.className = 'meta';
        cap.textContent = sz === 16 ? '1x (16×16)' : '2x (32×32)';
        wrap.appendChild(c);
        wrap.appendChild(cap);
        row.appendChild(wrap);
      });
      card.appendChild(row);
      grid.appendChild(card);
    });
  </script>
</body>
</html>`;
}

function screenshotHtml(htmlPath, pngPath, itemCount) {
  const browser = findBrowser();
  if (!browser) {
    throw new Error('No headless Chrome/Chromium/Edge binary found for PNG export');
  }
  const profileDir = fs.mkdtempSync(path.join(os.tmpdir(), 'kytrix-brand-chrome-'));
  const height = 1120 + Math.ceil(itemCount / 6) * 260;
  try {
    const res = spawnSync(
      browser,
      [
        '--headless=new',
        '--disable-gpu',
        '--no-first-run',
        '--no-default-browser-check',
        '--hide-scrollbars',
        `--user-data-dir=${profileDir}`,
        `--window-size=1260,${height}`,
        '--virtual-time-budget=3000',
        `--screenshot=${pngPath}`,
        pathToFileURL(htmlPath).href,
      ],
      { stdio: 'pipe', encoding: 'utf8' },
    );
    if (res.status !== 0 || !fs.existsSync(pngPath)) {
      throw new Error(`Browser screenshot failed (exit ${res.status}): ${res.stderr}`);
    }
  } finally {
    fs.rmSync(profileDir, { recursive: true, force: true });
  }
}

function main() {
  const opts = parseArgs(process.argv.slice(2));
  const files = fs.readdirSync(opts.dir).filter((f) => f.endsWith('.svg')).sort();
  if (files.length === 0) {
    console.error(`No SVG files found in ${opts.dir}`);
    process.exit(1);
  }

  let failed = false;
  const items = [];
  for (const f of files) {
    const raw = fs.readFileSync(path.join(opts.dir, f), 'utf8');
    const res = auditSvg(f, raw);
    items.push(res);
    const w = (res.box.maxX - res.box.minX).toFixed(2);
    const h = (res.box.maxY - res.box.minY).toFixed(2);
    const status = res.errors.length === 0 ? 'OK' : 'FAIL';
    console.log(`[${status}] ${f} (${res.svg.length}B) box=${w}x${h} margin=(L${res.box.minX.toFixed(2)} R${(16 - res.box.maxX).toFixed(2)} T${res.box.minY.toFixed(2)} B${(16 - res.box.maxY).toFixed(2)})`);
    for (const wmsg of res.warnings) console.log(`  WARN: ${wmsg}`);
    for (const emsg of res.errors) {
      console.error(`  ERR:  ${emsg}`);
      failed = true;
    }
  }

  if (opts.outHtml || opts.outPng) {
    const htmlPath = opts.outHtml || path.join(os.tmpdir(), 'kytrix_branding_preview.html');
    fs.mkdirSync(path.dirname(htmlPath), { recursive: true });
    fs.writeFileSync(htmlPath, buildHtml(items, opts.overlays), 'utf8');
    console.log(`Wrote preview HTML: ${htmlPath}`);
    if (opts.outPng) {
      fs.mkdirSync(path.dirname(opts.outPng), { recursive: true });
      screenshotHtml(htmlPath, opts.outPng, items.length);
      console.log(`Wrote preview PNG:  ${opts.outPng}`);
    }
  }

  if (failed) {
    process.exit(1);
  }
}

main();
