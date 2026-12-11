// Safe programmatic DOM, SVG icon, formatting, theme, and API utilities.
// All DOM nodes and SVG shapes are built strictly via programmatic DOM APIs.

const SVG_NS = 'http://www.w3.org/2000/svg';

// OpenBeans icon definitions matching apps/openbeans-desktop/src/icons.rs
export const ICONS = {
  bean: {
    view: 20,
    shapes: [
      ['path', { d: 'M15.09 4.91C17.08 6.90 16.42 10.80 13.61 13.61C10.80 16.42 6.90 17.08 4.91 15.09C2.92 13.10 3.58 9.20 6.39 6.39C9.20 3.58 13.10 2.92 15.09 4.91Z', fill: 'currentColor', 'fill-opacity': '0.16', stroke: 'currentColor', 'stroke-width': '1.65', 'stroke-linejoin': 'round' }],
      ['path', { d: 'M14.7 5.3C11.9 6.9 11.4 8.6 10 10C8.6 11.4 8.1 13.1 5.3 14.7', fill: 'none', stroke: 'currentColor', 'stroke-width': '1.6', 'stroke-linecap': 'round' }],
    ],
  },
  overview: {
    view: 16,
    shapes: [
      ['path', { d: 'M2.5 2.75V13.25H13.5M4.5 10.25L7.1 7.25L9.4 9.15L12.8 4.75', fill: 'none', stroke: 'currentColor', 'stroke-width': '1.35', 'stroke-linecap': 'round', 'stroke-linejoin': 'round' }],
    ],
  },
  journal: {
    view: 16,
    shapes: [
      ['path', { d: 'M2.75 4.25H3.75M6 4.25H13.25M2.75 8H3.75M6 8H13.25M2.75 11.75H3.75M6 11.75H10.75', fill: 'none', stroke: 'currentColor', 'stroke-width': '1.35', 'stroke-linecap': 'round' }],
    ],
  },
  accounts: {
    view: 16,
    shapes: [
      ['path', { d: 'M3 2.75H7.25V5.75H3ZM5.1 5.75V12.25H8.5M5.1 9H8.5M8.5 9H13M8.5 12.25H12.25', fill: 'none', stroke: 'currentColor', 'stroke-width': '1.35', 'stroke-linecap': 'round', 'stroke-linejoin': 'round' }],
    ],
  },
  holdings: {
    view: 16,
    shapes: [
      ['ellipse', { cx: '8', cy: '4.4', rx: '4.75', ry: '1.9', fill: 'none', stroke: 'currentColor', 'stroke-width': '1.35' }],
      ['path', { d: 'M3.25 4.4V11.5C3.25 12.55 5.38 13.4 8 13.4C10.62 13.4 12.75 12.55 12.75 11.5V4.4M3.25 7.95C3.25 9 5.38 9.85 8 9.85C10.62 9.85 12.75 9 12.75 7.95', fill: 'none', stroke: 'currentColor', 'stroke-width': '1.35', 'stroke-linecap': 'round' }],
    ],
  },
  queries: {
    view: 16,
    shapes: [
      ['rect', { x: '2.25', y: '3.25', width: '11.5', height: '9.5', rx: '1.6', fill: 'none', stroke: 'currentColor', 'stroke-width': '1.35' }],
      ['path', { d: 'M4.8 6.25L7.05 8L4.8 9.75M8.4 9.75H11.1', fill: 'none', stroke: 'currentColor', 'stroke-width': '1.35', 'stroke-linecap': 'round', 'stroke-linejoin': 'round' }],
    ],
  },
  ledger: {
    view: 16,
    shapes: [
      ['path', { d: 'M2.25 13H13.75M3.6 13V8.75M6.55 13V4.5M9.5 13V6.75M12.45 13V3.25', fill: 'none', stroke: 'currentColor', 'stroke-width': '1.35', 'stroke-linecap': 'round' }],
    ],
  },
  triage: {
    view: 16,
    shapes: [
      ['path', { d: 'M3.75 2.75V13.25M3.75 3.5H11.75L9.85 6.5L11.75 9.5H3.75', fill: 'none', stroke: 'currentColor', 'stroke-width': '1.35', 'stroke-linecap': 'round', 'stroke-linejoin': 'round' }],
    ],
  },
  import: {
    view: 16,
    shapes: [
      ['path', { d: 'M8 2.5V9.5M5.25 6.75L8 9.5L10.75 6.75M2.75 10.5V12.25C2.75 12.8 3.2 13.25 3.75 13.25H12.25C12.8 13.25 13.25 12.8 13.25 12.25V10.5', fill: 'none', stroke: 'currentColor', 'stroke-width': '1.35', 'stroke-linecap': 'round', 'stroke-linejoin': 'round' }],
    ],
  },
  search: {
    view: 16,
    shapes: [
      ['circle', { cx: '7', cy: '7', r: '4.1', fill: 'none', stroke: 'currentColor', 'stroke-width': '1.35' }],
      ['path', { d: 'M10.1 10.1L13.3 13.3', fill: 'none', stroke: 'currentColor', 'stroke-width': '1.35', 'stroke-linecap': 'round' }],
    ],
  },
  sun: {
    view: 16,
    shapes: [
      ['circle', { cx: '8', cy: '8', r: '2.75', fill: 'none', stroke: 'currentColor', 'stroke-width': '1.35' }],
      ['path', { d: 'M8 2.25V3.5M8 12.5V13.75M2.25 8H3.5M12.5 8H13.75M3.93 3.93L4.82 4.82M11.18 11.18L12.07 12.07M12.07 3.93L11.18 4.82M4.82 11.18L3.93 12.07', fill: 'none', stroke: 'currentColor', 'stroke-width': '1.35', 'stroke-linecap': 'round' }],
    ],
  },
  moon: {
    view: 16,
    shapes: [
      ['path', { d: 'M12.75 9.8A4.85 4.85 0 0 1 6.2 3.25A5.15 5.15 0 1 0 12.75 9.8Z', fill: 'none', stroke: 'currentColor', 'stroke-width': '1.35', 'stroke-linecap': 'round', 'stroke-linejoin': 'round' }],
    ],
  },
  inspector: {
    view: 16,
    shapes: [
      ['rect', { x: '2.25', y: '3', width: '11.5', height: '10', rx: '1.75', fill: 'none', stroke: 'currentColor', 'stroke-width': '1.35' }],
      ['path', { d: 'M9.85 3V13', fill: 'none', stroke: 'currentColor', 'stroke-width': '1.35' }],
    ],
  },
  menu: {
    view: 16,
    shapes: [
      ['path', { d: 'M2.75 4.5H13.25M2.75 8H13.25M2.75 11.5H13.25', fill: 'none', stroke: 'currentColor', 'stroke-width': '1.4', 'stroke-linecap': 'round' }],
    ],
  },
  chevronRight: {
    view: 16,
    shapes: [
      ['path', { d: 'M6.25 4.25L10 8L6.25 11.75', fill: 'none', stroke: 'currentColor', 'stroke-width': '1.35', 'stroke-linecap': 'round', 'stroke-linejoin': 'round' }],
    ],
  },
  chevronDown: {
    view: 16,
    shapes: [
      ['path', { d: 'M4.25 6.25L8 10L11.75 6.25', fill: 'none', stroke: 'currentColor', 'stroke-width': '1.35', 'stroke-linecap': 'round', 'stroke-linejoin': 'round' }],
    ],
  },
  close: {
    view: 16,
    shapes: [
      ['path', { d: 'M4.25 4.25L11.75 11.75M11.75 4.25L4.25 11.75', fill: 'none', stroke: 'currentColor', 'stroke-width': '1.35', 'stroke-linecap': 'round' }],
    ],
  },
  warning: {
    view: 16,
    shapes: [
      ['path', { d: 'M8 2.6L13.75 12.8H2.25L8 2.6ZM8 6.4V9.3', fill: 'none', stroke: 'currentColor', 'stroke-width': '1.35', 'stroke-linecap': 'round', 'stroke-linejoin': 'round' }],
      ['circle', { cx: '8', cy: '11.15', r: '0.7', fill: 'currentColor' }],
    ],
  },
  check: {
    view: 16,
    shapes: [
      ['path', { d: 'M3.25 8.4L6.4 11.55L12.75 4.75', fill: 'none', stroke: 'currentColor', 'stroke-width': '1.4', 'stroke-linecap': 'round', 'stroke-linejoin': 'round' }],
    ],
  },
  tag: {
    view: 16,
    shapes: [
      ['path', { d: 'M6.25 3L4.95 13M11.05 3L9.75 13M3.25 6.15H12.75M2.75 9.85H12.25', fill: 'none', stroke: 'currentColor', 'stroke-width': '1.35', 'stroke-linecap': 'round' }],
    ],
  },
  command: {
    view: 16,
    shapes: [
      ['path', { d: 'M8.85 2.35L4.1 8.55H7.9L7.15 13.65L11.9 7.45H8.1L8.85 2.35Z', fill: 'none', stroke: 'currentColor', 'stroke-width': '1.3', 'stroke-linecap': 'round', 'stroke-linejoin': 'round' }],
    ],
  },
  copy: {
    view: 16,
    shapes: [
      ['rect', { x: '5.5', y: '5.5', width: '7.25', height: '7.25', rx: '1.2', fill: 'none', stroke: 'currentColor', 'stroke-width': '1.3' }],
      ['path', { d: 'M3.25 10.25V4.25C3.25 3.7 3.7 3.25 4.25 3.25H10.25', fill: 'none', stroke: 'currentColor', 'stroke-width': '1.3', 'stroke-linecap': 'round' }],
    ],
  },
  plus: {
    view: 16,
    shapes: [
      ['path', { d: 'M8 3.25V12.75M3.25 8H12.75', fill: 'none', stroke: 'currentColor', 'stroke-width': '1.5', 'stroke-linecap': 'round' }],
    ],
  },
  paperclip: {
    view: 16,
    shapes: [
      ['path', { d: 'M10.8 4.6L5.8 9.6C5.1 10.3 5.1 11.4 5.8 12.1C6.5 12.8 7.6 12.8 8.3 12.1L12.6 7.8C13.8 6.6 13.8 4.7 12.6 3.5C11.4 2.3 9.5 2.3 8.3 3.5L3.9 7.9C2.2 9.6 2.2 12.3 3.9 14', fill: 'none', stroke: 'currentColor', 'stroke-width': '1.3', 'stroke-linecap': 'round', 'stroke-linejoin': 'round' }],
    ],
  },
  pin: {
    view: 16,
    shapes: [
      ['path', { d: 'M5.5 3.25H10.5L9.75 7.25L11.75 9.25H4.25L6.25 7.25L5.5 3.25ZM8 9.25V13.25', fill: 'none', stroke: 'currentColor', 'stroke-width': '1.3', 'stroke-linecap': 'round', 'stroke-linejoin': 'round' }],
    ],
  },
  lock: {
    view: 16,
    shapes: [
      ['rect', { x: '3.5', y: '7.25', width: '9', height: '6', rx: '1.5', fill: 'none', stroke: 'currentColor', 'stroke-width': '1.35' }],
      ['path', { d: 'M5.5 7.25V5.25A2.5 2.5 0 0 1 10.5 5.25V7.25', fill: 'none', stroke: 'currentColor', 'stroke-width': '1.35', 'stroke-linecap': 'round' }],
    ],
  },
  download: {
    view: 16,
    shapes: [
      ['path', { d: 'M8 2.75V10.25M5.25 7.75L8 10.5L10.75 7.75M3 12.75H13', fill: 'none', stroke: 'currentColor', 'stroke-width': '1.35', 'stroke-linecap': 'round', 'stroke-linejoin': 'round' }],
    ],
  },
  refresh: {
    view: 16,
    shapes: [
      ['path', { d: 'M12.75 8A4.75 4.75 0 1 1 11.4 4.65M12.75 3.25V5.75H10.25', fill: 'none', stroke: 'currentColor', 'stroke-width': '1.35', 'stroke-linecap': 'round', 'stroke-linejoin': 'round' }],
    ],
  },
  logout: {
    view: 16,
    shapes: [
      ['path', { d: 'M6.25 3H3.75A1 1 0 0 0 2.75 4V12A1 1 0 0 0 3.75 13H6.25M10.25 5.25L13.25 8L10.25 10.75M6 8H13', fill: 'none', stroke: 'currentColor', 'stroke-width': '1.35', 'stroke-linecap': 'round', 'stroke-linejoin': 'round' }],
    ],
  },
};

export function svgEl(tag, attrs = {}, children = []) {
  const node = document.createElementNS(SVG_NS, tag);
  for (const [k, v] of Object.entries(attrs)) {
    if (v === null || v === undefined || v === false) continue;
    node.setAttribute(k, String(v));
  }
  for (const child of children) {
    if (child == null || child === false) continue;
    if (typeof child === 'string' || typeof child === 'number') {
      node.appendChild(document.createTextNode(String(child)));
    } else {
      node.appendChild(child);
    }
  }
  return node;
}

export function icon(name, size = 16, className = '') {
  const spec = ICONS[name] || ICONS.command;
  const svg = svgEl('svg', {
    width: size,
    height: size,
    viewBox: `0 0 ${spec.view} ${spec.view}`,
    'aria-hidden': 'true',
    focusable: 'false',
    class: className ? `ob-icon ${className}` : 'ob-icon',
  });
  for (const [tag, attrs] of spec.shapes) {
    svg.appendChild(svgEl(tag, attrs));
  }
  return svg;
}

export function el(tag, props = {}, ...children) {
  const node = document.createElement(tag);
  if (props) {
    for (const [key, val] of Object.entries(props)) {
      if (val === null || val === undefined || val === false) continue;
      if (key === 'class' || key === 'className') {
        node.className = val;
      } else if (key === 'text') {
        node.textContent = String(val);
      } else if (key === 'dataset' && typeof val === 'object') {
        for (const [dk, dv] of Object.entries(val)) {
          if (dv !== undefined && dv !== null) node.dataset[dk] = String(dv);
        }
      } else if (key === 'style' && typeof val === 'object') {
        for (const [sk, sv] of Object.entries(val)) {
          if (sv !== undefined && sv !== null) {
            if (sk.startsWith('--')) node.style.setProperty(sk, String(sv));
            else node.style[sk] = String(sv);
          }
        }
      } else if (key.startsWith('on') && typeof val === 'function') {
        node.addEventListener(key.slice(2).toLowerCase(), val);
      } else if (key === 'checked' || key === 'disabled' || key === 'selected' || key === 'value' || key === 'open' || key === 'indeterminate') {
        node[key] = val;
      } else if (val === true) {
        node.setAttribute(key, '');
      } else {
        node.setAttribute(key, String(val));
      }
    }
  }
  appendChildren(node, children);
  return node;
}

function appendChildren(parent, items) {
  for (const item of items) {
    if (item === null || item === undefined || item === false) continue;
    if (Array.isArray(item)) {
      appendChildren(parent, item);
    } else if (typeof item === 'string' || typeof item === 'number') {
      parent.appendChild(document.createTextNode(String(item)));
    } else {
      parent.appendChild(item);
    }
  }
}

export function clear(node) {
  node.replaceChildren();
}

export function replace(node, ...children) {
  const frag = document.createDocumentFragment();
  appendChildren(frag, children);
  node.replaceChildren(frag);
}

// Base-relative URL resolution so reverse-proxy base_path works seamlessly
export function assetBaseUrl() {
  const link = document.querySelector('link[rel="stylesheet"]');
  if (link && link.href) return link.href;
  return window.location.href;
}

export function apiUrl(path, query = null) {
  const clean = path.replace(/^\/+/, '');
  const u = new URL(clean, assetBaseUrl());
  if (query && typeof query === 'object') {
    for (const [k, v] of Object.entries(query)) {
      if (v === null || v === undefined || v === '') continue;
      u.searchParams.set(k, String(v));
    }
  }
  return u.toString();
}

export class ApiError extends Error {
  constructor(status, message, code = null) {
    super(message || `HTTP ${status}`);
    this.status = status;
    this.code = code;
  }
}

export async function apiJson(path, { method = 'GET', query = null, body = undefined, signal = undefined, headers = undefined } = {}) {
  const url = apiUrl(path, query);
  const opts = {
    method,
    credentials: 'same-origin',
    headers: { Accept: 'application/json', ...headers },
    signal,
  };
  if (body !== undefined) {
    opts.headers['Content-Type'] = 'application/json';
    opts.body = JSON.stringify(body);
  }
  const resp = await fetch(url, opts);
  const text = await resp.text();
  let data = null;
  if (text) {
    try {
      data = JSON.parse(text);
    } catch (_) {
      data = { error: text };
    }
  }
  if (!resp.ok) {
    const msg = (data && (data.error || data.message)) || `Request failed (${resp.status})`;
    throw new ApiError(resp.status, msg, data && data.code);
  }
  return data;
}

// Exact decimal string formatting without float precision loss.
// Accepts string or number; returns grouped string with currency optional.
export function formatDecimal(raw, { decimals = 2, signed = false, compact = false } = {}) {
  if (raw === null || raw === undefined || raw === '') return '-';
  const str = String(raw).trim();
  if (!str) return '-';
  if (compact) {
    const n = Number(str);
    if (!Number.isFinite(n)) return str;
    const abs = Math.abs(n);
    const sign = n < 0 ? '-' : (signed && n > 0 ? '+' : '');
    if (abs >= 1e9) return `${sign}${(abs / 1e9).toFixed(2)}B`;
    if (abs >= 1e6) return `${sign}${(abs / 1e6).toFixed(2)}M`;
    if (abs >= 1e4) return `${sign}${(abs / 1e3).toFixed(1)}k`;
    return `${sign}${abs.toLocaleString('en-US', { minimumFractionDigits: decimals, maximumFractionDigits: decimals })}`;
  }
  // Exact string grouping for authoritative decimal strings
  const m = str.match(/^([+-]?)(\d+)(?:\.(\d+))?$/);
  if (!m) return str;
  let [, sign, intPart, fracPart = ''] = m;
  const isZero = /^0+$/.test(intPart) && /^0*$/.test(fracPart);
  if (isZero) sign = '';
  else if (signed && !sign) sign = '+';
  const grouped = intPart.replace(/\B(?=(\d{3})+(?!\d))/g, ',');
  if (decimals === null) {
    return fracPart ? `${sign}${grouped}.${fracPart}` : `${sign}${grouped}`;
  }
  if (decimals === 0) return `${sign}${grouped}`;
  // Preserve exact rounding for string display if fracPart is longer, or pad
  let frac = fracPart;
  if (frac.length < decimals) {
    frac = frac.padEnd(decimals, '0');
  } else if (frac.length > decimals) {
    // Keep extra precision if non-zero trailing digits? For money display round cleanly via BigInt
    const scale = BigInt('1' + '0'.repeat(decimals));
    const extra = frac.length - decimals;
    const div = BigInt('1' + '0'.repeat(extra));
    const full = BigInt(intPart + frac);
    const half = div / 2n;
    const rounded = (full + half) / div;
    const rInt = (rounded / scale).toString();
    const rFrac = (rounded % scale).toString().padStart(decimals, '0');
    const rGrouped = rInt.replace(/\B(?=(\d{3})+(?!\d))/g, ',');
    return `${sign}${rGrouped}.${rFrac}`;
  }
  return `${sign}${grouped}.${frac}`;
}

export function formatMoney(amount, currency = 'USD', opts = {}) {
  if (amount === null || amount === undefined || amount === '') return '-';
  const formatted = formatDecimal(amount, opts);
  if (!currency) return formatted;
  return `${formatted} ${currency}`;
}

export function formatAmountObj(amt, opts = {}) {
  if (!amt) return '-';
  if (typeof amt === 'string' || typeof amt === 'number') {
    return formatDecimal(amt, opts);
  }
  if (typeof amt === 'object' && amt.number !== undefined) {
    return formatMoney(amt.number, amt.commodity || '', opts);
  }
  return String(amt);
}

export function formatUnitsMap(units, opts = {}) {
  if (!units || typeof units !== 'object') return '-';
  const entries = Object.entries(units).filter(([, v]) => v !== null && v !== undefined && String(v) !== '0' && String(v) !== '0.00');
  if (entries.length === 0) return '0';
  return entries
    .slice(0, 4)
    .map(([ccy, num]) => formatMoney(num, ccy, opts))
    .join(', ') + (entries.length > 4 ? ` (+${entries.length - 4})` : '');
}

export function formatBalance(bal, currency = 'USD', mode = 'market', opts = {}) {
  if (bal === null || bal === undefined) return '-';
  if (typeof bal === 'string' || typeof bal === 'number') {
    return formatMoney(bal, currency, opts);
  }
  if (typeof bal === 'object') {
    if (mode !== 'units' && bal.value !== null && bal.value !== undefined) {
      return formatMoney(bal.value, currency, opts);
    }
    if (bal.units && typeof bal.units === 'object') {
      return formatUnitsMap(bal.units, opts);
    }
    if (bal.number !== undefined) {
      return formatMoney(bal.number, bal.commodity || currency, opts);
    }
  }
  return String(bal);
}

export function formatCellValue(cell) {
  if (cell === null || cell === undefined) return '';
  if (typeof cell === 'string' || typeof cell === 'number' || typeof cell === 'boolean') {
    return String(cell);
  }
  if (Array.isArray(cell)) {
    return cell.map((item) => formatCellValue(item)).join(', ');
  }
  if (typeof cell === 'object') {
    if (cell.number !== undefined && cell.commodity !== undefined) {
      return formatMoney(cell.number, cell.commodity);
    }
    if (cell.units && typeof cell.units === 'object') {
      return formatUnitsMap(cell.units);
    }
    return Object.entries(cell)
      .map(([k, v]) => `${formatDecimal(v)} ${k}`)
      .join(', ');
  }
  return String(cell);
}

export function formatCount(n) {
  if (n === null || n === undefined) return '0';
  const num = Number(n);
  if (!Number.isFinite(num)) return String(n);
  return num.toLocaleString('en-US');
}

export function formatPct(raw, { signed = false, decimals = 1 } = {}) {
  if (raw === null || raw === undefined || raw === '') return '-';
  const n = Number(raw);
  if (!Number.isFinite(n)) return String(raw);
  const sign = signed && n > 0 ? '+' : '';
  return `${sign}${n.toFixed(decimals)}%`;
}

export function formatLatency(us) {
  if (us === null || us === undefined) return '';
  const n = Number(us);
  if (!Number.isFinite(n)) return '';
  if (n < 1000) return `${Math.round(n)} us`;
  return `${(n / 1000).toFixed(1)} ms`;
}

export function signClass(raw) {
  if (raw === null || raw === undefined || raw === '') return '';
  const n = Number(raw);
  if (!Number.isFinite(n) || n === 0) return '';
  return n > 0 ? 'num-pos' : 'num-neg';
}

export function debounce(fn, ms = 180) {
  let timer = null;
  return (...args) => {
    clearTimeout(timer);
    timer = setTimeout(() => fn(...args), ms);
  };
}

// Theme management per Modern Web Guidance dark-mode-toggle
const SCHEME_KEY = 'openbeans-color-scheme';

export function getSystemScheme() {
  return window.matchMedia && window.matchMedia('(prefers-color-scheme: dark)').matches ? 'dark' : 'light';
}

export function getStoredScheme() {
  try {
    const v = localStorage.getItem(SCHEME_KEY);
    return v === 'dark' || v === 'light' ? v : null;
  } catch (_) {
    return null;
  }
}

export function getEffectiveScheme() {
  return getStoredScheme() || getSystemScheme();
}

export function applySchemeMeta(stored) {
  const meta = document.querySelector('meta[name="color-scheme"]');
  if (meta) {
    meta.setAttribute('content', stored || 'light dark');
  }
}

export function toggleColorScheme() {
  const current = getEffectiveScheme();
  const target = current === 'dark' ? 'light' : 'dark';
  const system = getSystemScheme();
  try {
    if (target === system) {
      localStorage.removeItem(SCHEME_KEY);
      applySchemeMeta(null);
    } else {
      localStorage.setItem(SCHEME_KEY, target);
      applySchemeMeta(target);
    }
  } catch (_) {
    applySchemeMeta(target);
  }
  return target;
}

export function initSchemeSync(onChange) {
  window.addEventListener('storage', (e) => {
    if (e.key === SCHEME_KEY) {
      applySchemeMeta(getStoredScheme());
      if (onChange) onChange(getEffectiveScheme());
    }
  });
}

// Progressive enhancement fallback for <dialog closedby="any"> (Safari)
export function installDialogLightDismissFallback() {
  if ('closedBy' in HTMLDialogElement.prototype) return;
  const outside = (e, dialog) => {
    const r = dialog.getBoundingClientRect();
    return e.clientX < r.left || e.clientX > r.right || e.clientY < r.top || e.clientY > r.bottom;
  };
  for (const dialog of document.querySelectorAll('dialog[closedby="any"]')) {
    let pressedOutside = false;
    dialog.addEventListener('pointerdown', (e) => {
      pressedOutside = outside(e, dialog);
    });
    dialog.addEventListener('pointerup', (e) => {
      if (pressedOutside && outside(e, dialog)) dialog.close();
    });
  }
}

export function downloadTextFile(filename, text, mime = 'text/csv;charset=utf-8') {
  const blob = new Blob([text], { type: mime });
  const url = URL.createObjectURL(blob);
  const a = el('a', { href: url, download: filename, class: 'sr-only' });
  document.body.appendChild(a);
  a.click();
  setTimeout(() => {
    URL.revokeObjectURL(url);
    a.remove();
  }, 500);
}

export function formatUnifiedDiff(diffText) {
  const pre = el('div', { class: 'ob-diff', role: 'region', 'aria-label': 'Unified diff preview', tabindex: '0' });
  const lines = String(diffText || '').split('\n');
  for (const line of lines) {
    let cls = 'ob-diff-line';
    if (line.startsWith('+++') || line.startsWith('---') || line.startsWith('@@')) {
      cls += ' ob-diff-meta';
    } else if (line.startsWith('+')) {
      cls += ' ob-diff-add';
    } else if (line.startsWith('-')) {
      cls += ' ob-diff-del';
    }
    pre.appendChild(el('div', { class: cls, text: line || ' ' }));
  }
  return pre;
}

export function tableWrap(tableEl, label) {
  return el('div', {
    class: 'table-wrapper',
    tabindex: '0',
    role: 'region',
    'aria-label': label,
  }, tableEl);
}

export function shortAccount(account) {
  if (!account) return '';
  const parts = String(account).split(':');
  return parts.length > 1 ? parts.slice(1).join(':') : account;
}

export function accountRootClass(account) {
  if (!account) return '';
  const root = String(account).split(':')[0].toLowerCase();
  if (root === 'assets' || root === 'income') return 'acct-assets';
  if (root === 'liabilities' || root === 'expenses') return 'acct-expenses';
  if (root === 'equity') return 'acct-equity';
  return '';
}

export function copyToClipboard(text) {
  if (navigator.clipboard && navigator.clipboard.writeText) {
    return navigator.clipboard.writeText(text);
  }
  return Promise.reject(new Error('Clipboard unavailable'));
}
