// Interactive SVG chart components for OpenBeans Web App.
// Zero inline styles; uses SVG presentation attributes & CSS classes.

import { el, svgEl, formatDecimal, formatMoney, shortAccount } from './dom.js';

const SERIES_VARS = [
  'var(--ob-series-0)',
  'var(--ob-series-1)',
  'var(--ob-series-2)',
  'var(--ob-series-3)',
  'var(--ob-series-4)',
  'var(--ob-series-5)',
  'var(--ob-series-6)',
  'var(--ob-series-7)',
  'var(--ob-series-8)',
];

function numVal(v) {
  if (v === null || v === undefined || v === '') return null;
  const n = Number(v);
  return Number.isFinite(n) ? n : null;
}

function niceTicks(minV, maxV, count = 4) {
  if (!Number.isFinite(minV) || !Number.isFinite(maxV)) return [0];
  if (minV === maxV) {
    const pad = Math.abs(minV) * 0.1 || 1;
    minV -= pad;
    maxV += pad;
  }
  const span = maxV - minV;
  const rawStep = span / Math.max(1, count - 1);
  const mag = Math.pow(10, Math.floor(Math.log10(rawStep)));
  const norm = rawStep / mag;
  const step = (norm <= 1 ? 1 : norm <= 2 ? 2 : norm <= 5 ? 5 : 10) * mag;
  const start = Math.floor(minV / step) * step;
  const end = Math.ceil(maxV / step) * step;
  const ticks = [];
  for (let v = start; v <= end + step * 0.5; v += step) {
    ticks.push(v);
    if (ticks.length > 8) break;
  }
  return ticks;
}

// 1. Net Worth Area / Line Chart
export function renderNetWorthChart(series, { currency = 'USD', onPointSelect = null } = {}) {
  const pts = (series || [])
    .map((p) => ({
      date: p.date || p.month || '',
      label: p.month || p.date || '',
      raw: p.net_worth,
      val: numVal(p.net_worth),
      assets: p.assets,
      liabilities: p.liabilities,
    }))
    .filter((p) => p.val !== null);

  if (pts.length === 0) {
    return el('div', { class: 'ob-empty', text: 'No valued net worth series available for this period or mode.' });
  }

  const W = 680;
  const H = 220;
  const pad = { top: 14, right: 16, bottom: 26, left: 66 };
  const plotW = W - pad.left - pad.right;
  const plotH = H - pad.top - pad.bottom;

  const vals = pts.map((p) => p.val);
  const minRaw = Math.min(...vals);
  const maxRaw = Math.max(...vals);
  const ticks = niceTicks(minRaw, maxRaw, 4);
  const yMin = ticks[0];
  const yMax = ticks[ticks.length - 1];
  const ySpan = yMax - yMin || 1;

  const xOf = (i) => pad.left + (pts.length === 1 ? plotW / 2 : (i / (pts.length - 1)) * plotW);
  const yOf = (v) => pad.top + plotH - ((v - yMin) / ySpan) * plotH;

  const svg = svgEl('svg', {
    class: 'ob-svg-chart',
    viewBox: `0 0 ${W} ${H}`,
    role: 'img',
    'aria-label': `Net worth trend in ${currency}`,
  });

  // Grid lines & Y axis labels
  for (const t of ticks) {
    const y = yOf(t);
    svg.appendChild(svgEl('line', { class: 'ob-chart-grid', x1: pad.left, y1: y, x2: W - pad.right, y2: y }));
    svg.appendChild(svgEl('text', {
      class: 'ob-chart-axis',
      x: pad.left - 8,
      y: y + 3.5,
      'text-anchor': 'end',
    }, [formatDecimal(t, { compact: true, decimals: 0 })]));
  }

  // Area & line paths
  const coords = pts.map((p, i) => [xOf(i), yOf(p.val)]);
  const lineD = coords.map(([x, y], i) => `${i === 0 ? 'M' : 'L'}${x.toFixed(1)},${y.toFixed(1)}`).join(' ');
  const baseY = yOf(Math.max(yMin, Math.min(yMax, 0)));
  const areaD = `${lineD} L${coords[coords.length - 1][0].toFixed(1)},${baseY.toFixed(1)} L${coords[0][0].toFixed(1)},${baseY.toFixed(1)} Z`;

  svg.appendChild(svgEl('path', { class: 'ob-chart-area', d: areaD }));
  svg.appendChild(svgEl('path', { class: 'ob-chart-line', d: lineD }));

  // X axis labels (up to 6 evenly spaced)
  const labelCount = Math.min(6, pts.length);
  for (let k = 0; k < labelCount; k++) {
    const idx = labelCount === 1 ? 0 : Math.round((k / (labelCount - 1)) * (pts.length - 1));
    const anchor = k === 0 ? 'start' : k === labelCount - 1 ? 'end' : 'middle';
    svg.appendChild(svgEl('text', {
      class: 'ob-chart-axis',
      x: xOf(idx).toFixed(1),
      y: H - 6,
      'text-anchor': anchor,
    }, [pts[idx].label]));
  }

  const tip = el('div', { class: 'ob-chart-tooltip' },
    el('span', { class: 'text-muted', text: 'Hover or click a month to inspect net worth.' }),
    el('span', { class: 'mono', text: `${pts[pts.length - 1].label}: ${formatMoney(pts[pts.length - 1].raw, currency)}` }),
  );

  const hoverDot = svgEl('circle', {
    cx: coords[coords.length - 1][0],
    cy: coords[coords.length - 1][1],
    r: 4,
    fill: 'var(--ob-accent)',
    stroke: 'var(--ob-surface)',
    'stroke-width': 2,
  });
  svg.appendChild(hoverDot);

  // Interactive invisible hit targets
  const stepW = pts.length > 1 ? plotW / (pts.length - 1) : plotW;
  pts.forEach((p, i) => {
    const [cx, cy] = coords[i];
    const hit = svgEl('rect', {
      x: Math.max(pad.left, cx - stepW / 2),
      y: pad.top,
      width: Math.max(8, stepW),
      height: plotH,
      fill: 'transparent',
      cursor: onPointSelect ? 'pointer' : 'default',
    });
    const show = () => {
      hoverDot.setAttribute('cx', cx.toFixed(1));
      hoverDot.setAttribute('cy', cy.toFixed(1));
      const detail = [
        `${p.label}: ${formatMoney(p.raw, currency)}`,
        p.assets ? `Assets ${formatDecimal(p.assets, { compact: true })}` : '',
        p.liabilities ? `Liabilities ${formatDecimal(p.liabilities, { compact: true })}` : '',
      ].filter(Boolean).join(' · ');
      tip.replaceChildren(
        el('span', { class: 'mono', text: detail }),
        el('span', { class: 'text-muted', text: onPointSelect ? 'Click to filter journal' : '' }),
      );
    };
    hit.addEventListener('mouseenter', show);
    if (onPointSelect) {
      hit.addEventListener('click', () => onPointSelect(p));
    }
    svg.appendChild(hit);
  });

  return el('div', { class: 'ob-chart-box' }, svg, tip);
}

// 2. Monthly Income vs. Expenses Grouped Bar Chart
export function renderCashflowChart(series, { currency = 'USD', onMonthClick = null } = {}) {
  const rows = (series || []).map((r) => ({
    month: r.month || r.date || '',
    incomeRaw: r.income,
    expensesRaw: r.expenses,
    netRaw: r.net,
    income: Math.max(0, numVal(r.income) || 0),
    expenses: Math.max(0, Math.abs(numVal(r.expenses) || 0)),
  }));

  if (rows.length === 0) {
    return el('div', { class: 'ob-empty', text: 'No monthly cashflow bars for this period.' });
  }

  const slice = rows.slice(-24);
  const W = 680;
  const H = 220;
  const pad = { top: 14, right: 16, bottom: 26, left: 66 };
  const plotW = W - pad.left - pad.right;
  const plotH = H - pad.top - pad.bottom;

  const maxV = Math.max(1, ...slice.flatMap((r) => [r.income, r.expenses]));
  const ticks = niceTicks(0, maxV, 4);
  const yMax = ticks[ticks.length - 1] || maxV;
  const yOf = (v) => pad.top + plotH - (v / yMax) * plotH;

  const svg = svgEl('svg', {
    class: 'ob-svg-chart',
    viewBox: `0 0 ${W} ${H}`,
    role: 'img',
    'aria-label': `Monthly income versus expenses in ${currency}`,
  });

  for (const t of ticks) {
    const y = yOf(t);
    svg.appendChild(svgEl('line', { class: 'ob-chart-grid', x1: pad.left, y1: y, x2: W - pad.right, y2: y }));
    svg.appendChild(svgEl('text', {
      class: 'ob-chart-axis',
      x: pad.left - 8,
      y: y + 3.5,
      'text-anchor': 'end',
    }, [formatDecimal(t, { compact: true, decimals: 0 })]));
  }

  const tip = el('div', { class: 'ob-chart-tooltip' },
    el('span', { class: 'text-muted', text: 'Click any month to filter Journal to that month.' }),
    el('span', { class: 'mono', text: 'Green: Income · Red: Expenses' }),
  );

  const groupW = plotW / slice.length;
  const barGap = Math.min(3, groupW * 0.1);
  const barW = Math.max(2, Math.min(18, (groupW - barGap * 3) / 2));

  slice.forEach((r, i) => {
    const gx = pad.left + i * groupW + (groupW - (barW * 2 + barGap)) / 2;
    const incH = Math.max(0, plotH - (yOf(r.income) - pad.top));
    const expH = Math.max(0, plotH - (yOf(r.expenses) - pad.top));

    const showTip = () => {
      tip.replaceChildren(
        el('span', {
          class: 'mono',
          text: `${r.month} · In ${formatMoney(r.incomeRaw, currency)} · Out ${formatMoney(r.expensesRaw, currency)} · Net ${formatMoney(r.netRaw, currency, { signed: true })}`,
        }),
        el('span', { class: 'text-muted', text: onMonthClick ? 'Click to drill in' : '' }),
      );
    };

    const g = svgEl('g', { tabindex: onMonthClick ? '0' : null, role: onMonthClick ? 'button' : null, 'aria-label': `${r.month} cashflow` });
    const rInc = svgEl('rect', {
      class: 'ob-chart-bar-inc',
      x: gx.toFixed(1),
      y: (pad.top + plotH - incH).toFixed(1),
      width: barW.toFixed(1),
      height: Math.max(1, incH).toFixed(1),
      rx: 2,
    });
    const rExp = svgEl('rect', {
      class: 'ob-chart-bar-exp',
      x: (gx + barW + barGap).toFixed(1),
      y: (pad.top + plotH - expH).toFixed(1),
      width: barW.toFixed(1),
      height: Math.max(1, expH).toFixed(1),
      rx: 2,
    });
    g.appendChild(rInc);
    g.appendChild(rExp);
    g.addEventListener('mouseenter', showTip);
    g.addEventListener('focus', showTip);
    if (onMonthClick) {
      g.addEventListener('click', () => onMonthClick(r.month));
      g.addEventListener('keydown', (e) => {
        if (e.key === 'Enter' || e.key === ' ') {
          e.preventDefault();
          onMonthClick(r.month);
        }
      });
    }
    svg.appendChild(g);
  });

  const labelStep = Math.max(1, Math.ceil(slice.length / 6));
  for (let i = 0; i < slice.length; i += labelStep) {
    const cx = pad.left + (i + 0.5) * groupW;
    svg.appendChild(svgEl('text', {
      class: 'ob-chart-axis',
      x: cx.toFixed(1),
      y: H - 6,
      'text-anchor': 'middle',
    }, [slice[i].month]));
  }

  return el('div', { class: 'ob-chart-box' }, svg, tip);
}

// 3. Interactive Cubic-Bezier Cashflow Sankey
export function renderSankeyChart(data, { currency = 'USD', onAccountClick = null } = {}) {
  const incomes = (data && data.income_sources ? data.income_sources : [])
    .map(([acct, amt]) => ({ account: acct, raw: amt, val: Math.max(0, numVal(amt) || 0) }))
    .filter((d) => d.val > 0);
  const expenses = (data && data.expense_groups ? data.expense_groups : [])
    .map(([acct, amt]) => ({ account: acct, raw: amt, val: Math.max(0, numVal(amt) || 0) }))
    .filter((d) => d.val > 0);

  const netSavings = numVal(data && data.net_savings) || 0;
  const rightNodes = [...expenses];
  if (netSavings > 0) {
    rightNodes.push({ account: 'Net Savings', raw: data.net_savings, val: netSavings, isSavings: true });
  }

  if (incomes.length === 0 && rightNodes.length === 0) {
    return el('div', { class: 'ob-empty', text: 'No cashflow data available for Sankey in this period.' });
  }

  const W = 760;
  const H = 340;
  const padY = 20;
  const nodeW = 14;
  const leftX = 152;
  const midX = W / 2 - nodeW / 2;
  const rightX = W - 186;
  const gap = 8;

  const totalIn = Math.max(1e-6, incomes.reduce((s, d) => s + d.val, 0));
  const totalOut = Math.max(1e-6, rightNodes.reduce((s, d) => s + d.val, 0));
  const maxSide = Math.max(totalIn, totalOut);
  const usableH = H - padY * 2;
  const scaleLeft = (usableH - gap * Math.max(0, incomes.length - 1)) / maxSide;
  const scaleRight = (usableH - gap * Math.max(0, rightNodes.length - 1)) / maxSide;
  const scale = Math.max(0.0001, Math.min(scaleLeft, scaleRight));

  const svg = svgEl('svg', {
    class: 'ob-svg-chart',
    viewBox: `0 0 ${W} ${H}`,
    role: 'img',
    'aria-label': `Cashflow Sankey diagram in ${currency}`,
  });

  const tip = el('div', { class: 'ob-chart-tooltip' },
    el('span', { class: 'text-muted', text: 'Click any flow or node to inspect matching transactions in Journal.' }),
    el('span', { class: 'mono', text: `Total In: ${formatMoney(data.total_income, currency)} · Out: ${formatMoney(data.total_expenses, currency)}` }),
  );

  function ribbonPath(x0, y0t, y0b, x1, y1t, y1b) {
    const cx = (x0 + x1) / 2;
    return `M${x0},${y0t} C${cx},${y0t} ${cx},${y1t} ${x1},${y1t} L${x1},${y1b} C${cx},${y1b} ${cx},${y0b} ${x0},${y0b} Z`;
  }

  const midH = Math.max(20, maxSide * scale);
  const midTop = (H - midH) / 2;

  // Layout left nodes (Income Sources)
  let ly = (H - (incomes.reduce((s, d) => s + Math.max(4, d.val * scale), 0) + gap * Math.max(0, incomes.length - 1))) / 2;
  let midInCursor = midTop;

  incomes.forEach((d, idx) => {
    const h = Math.max(4, d.val * scale);
    const color = 'var(--ob-green)';
    const mTop = midInCursor;
    const mBot = Math.min(midTop + midH, mTop + (d.val / maxSide) * midH);
    midInCursor = mBot;

    const ribbon = svgEl('path', {
      class: 'ob-sankey-ribbon',
      d: ribbonPath(leftX + nodeW, ly, ly + h, midX, mTop, mBot),
      fill: color,
    });
    const rect = svgEl('rect', {
      class: 'ob-sankey-node',
      x: leftX,
      y: ly,
      width: nodeW,
      height: h,
      rx: 3,
      fill: color,
    });

    const label = shortAccount(d.account) || d.account;
    const txt = svgEl('text', {
      class: 'ob-chart-label',
      x: leftX - 8,
      y: ly + h / 2 - 2,
      'text-anchor': 'end',
    }, [label.slice(0, 22)]);
    const sub = svgEl('text', {
      class: 'ob-chart-sublabel',
      x: leftX - 8,
      y: ly + h / 2 + 10,
      'text-anchor': 'end',
    }, [formatDecimal(d.raw, { compact: true })]);

    const activate = () => {
      if (onAccountClick) onAccountClick(d.account);
    };
    const hover = () => {
      tip.replaceChildren(
        el('span', { class: 'mono', text: `${d.account}: ${formatMoney(d.raw, currency)}` }),
        el('span', { class: 'text-muted', text: `${((d.val / totalIn) * 100).toFixed(1)}% of income` }),
      );
    };
    for (const n of [ribbon, rect]) {
      n.addEventListener('mouseenter', hover);
      n.addEventListener('click', activate);
    }
    svg.appendChild(ribbon);
    svg.appendChild(rect);
    if (h >= 12 || idx < 6) {
      svg.appendChild(txt);
      svg.appendChild(sub);
    }
    ly += h + gap;
  });

  // Center node (Total Cashflow)
  svg.appendChild(svgEl('rect', {
    x: midX,
    y: midTop,
    width: nodeW,
    height: midH,
    rx: 3,
    fill: 'var(--ob-accent)',
  }));
  svg.appendChild(svgEl('text', {
    class: 'ob-chart-label',
    x: midX + nodeW / 2,
    y: Math.max(12, midTop - 6),
    'text-anchor': 'middle',
  }, [`Total ${formatDecimal(data.total_income, { compact: true })}`]));

  // Layout right nodes (Expense Groups + Net Savings)
  let ry = (H - (rightNodes.reduce((s, d) => s + Math.max(4, d.val * scale), 0) + gap * Math.max(0, rightNodes.length - 1))) / 2;
  let midOutCursor = midTop;

  rightNodes.forEach((d, idx) => {
    const h = Math.max(4, d.val * scale);
    const color = d.isSavings ? 'var(--ob-green)' : SERIES_VARS[idx % SERIES_VARS.length];
    const mTop = midOutCursor;
    const mBot = Math.min(midTop + midH, mTop + (d.val / maxSide) * midH);
    midOutCursor = mBot;

    const ribbon = svgEl('path', {
      class: 'ob-sankey-ribbon',
      d: ribbonPath(midX + nodeW, mTop, mBot, rightX, ry, ry + h),
      fill: color,
    });
    const rect = svgEl('rect', {
      class: 'ob-sankey-node',
      x: rightX,
      y: ry,
      width: nodeW,
      height: h,
      rx: 3,
      fill: color,
    });
    const label = d.isSavings ? 'Net Savings' : (shortAccount(d.account) || d.account);
    const txt = svgEl('text', {
      class: 'ob-chart-label',
      x: rightX + nodeW + 8,
      y: ry + h / 2 - 2,
      'text-anchor': 'start',
    }, [label.slice(0, 24)]);
    const sub = svgEl('text', {
      class: 'ob-chart-sublabel',
      x: rightX + nodeW + 8,
      y: ry + h / 2 + 10,
      'text-anchor': 'start',
    }, [formatDecimal(d.raw, { compact: true })]);

    const hover = () => {
      tip.replaceChildren(
        el('span', { class: 'mono', text: `${d.account}: ${formatMoney(d.raw, currency)}` }),
        el('span', { class: 'text-muted', text: `${((d.val / totalOut) * 100).toFixed(1)}% of allocation` }),
      );
    };
    const activate = () => {
      if (!d.isSavings && onAccountClick) onAccountClick(d.account);
    };
    for (const n of [ribbon, rect]) {
      n.addEventListener('mouseenter', hover);
      n.addEventListener('click', activate);
    }
    svg.appendChild(ribbon);
    svg.appendChild(rect);
    if (h >= 12 || idx < 8) {
      svg.appendChild(txt);
      svg.appendChild(sub);
    }
    ry += h + gap;
  });

  return el('div', { class: 'ob-chart-box' }, svg, tip);
}

// 4. Squarified Interactive Expense Treemap
function layoutSquarified(items, x, y, w, h) {
  const sorted = items
    .map((item) => ({ ...item, area: Math.max(0, numVal(item.value) || 0) }))
    .filter((item) => item.area > 0)
    .sort((a, b) => b.area - a.area);
  const total = sorted.reduce((s, i) => s + i.area, 0);
  if (total <= 0 || w <= 0 || h <= 0) return [];

  const scale = (w * h) / total;
  const scaled = sorted.map((item) => ({ ...item, scaledArea: item.area * scale }));
  const rects = [];

  function worst(row, sideLen) {
    if (row.length === 0 || sideLen <= 0) return Infinity;
    const sum = row.reduce((s, r) => s + r.scaledArea, 0);
    const maxA = Math.max(...row.map((r) => r.scaledArea));
    const minA = Math.min(...row.map((r) => r.scaledArea));
    const s2 = sideLen * sideLen;
    return Math.max((s2 * maxA) / (sum * sum), (sum * sum) / (s2 * minA));
  }

  let rx = x;
  let ry = y;
  let rw = w;
  let rh = h;
  let idx = 0;

  while (idx < scaled.length) {
    const horizontal = rw >= rh;
    const side = horizontal ? rh : rw;
    const row = [scaled[idx++]];
    while (idx < scaled.length) {
      const next = [...row, scaled[idx]];
      if (worst(next, side) <= worst(row, side)) {
        row.push(scaled[idx++]);
      } else {
        break;
      }
    }
    const rowSum = row.reduce((s, r) => s + r.scaledArea, 0);
    const thickness = side > 0 ? rowSum / side : 0;
    let cursor = horizontal ? ry : rx;
    for (const item of row) {
      const len = thickness > 0 ? item.scaledArea / thickness : 0;
      if (horizontal) {
        rects.push({ ...item, x: rx, y: cursor, w: thickness, h: len });
        cursor += len;
      } else {
        rects.push({ ...item, x: cursor, y: ry, w: len, h: thickness });
        cursor += len;
      }
    }
    if (horizontal) {
      rx += thickness;
      rw = Math.max(0, rw - thickness);
    } else {
      ry += thickness;
      rh = Math.max(0, rh - thickness);
    }
  }
  return rects;
}

export function renderTreemapChart(rootNode, { currency = 'USD', onAccountClick = null } = {}) {
  const children = (rootNode && rootNode.children) || [];
  if (children.length === 0) {
    return el('div', { class: 'ob-empty', text: 'No expense breakdown available for Treemap.' });
  }

  const W = 760;
  const H = 320;
  const tiles = layoutSquarified(children, 0, 0, W, H);

  const svg = svgEl('svg', {
    class: 'ob-svg-chart',
    viewBox: `0 0 ${W} ${H}`,
    role: 'img',
    'aria-label': `Expense treemap in ${currency}`,
  });

  const tip = el('div', { class: 'ob-chart-tooltip' },
    el('span', { class: 'text-muted', text: 'Click any tile to filter Journal by expense category.' }),
    el('span', { class: 'mono', text: `Total: ${formatMoney(rootNode.value, currency)}` }),
  );

  tiles.forEach((tile, idx) => {
    const gap = 2.5;
    const tw = Math.max(0, tile.w - gap);
    const th = Math.max(0, tile.h - gap);
    if (tw < 2 || th < 2) return;
    const fill = SERIES_VARS[idx % SERIES_VARS.length];
    const g = svgEl('g', {
      class: 'ob-treemap-tile',
      tabindex: '0',
      role: 'button',
      'aria-label': `${tile.label || tile.account}: ${formatMoney(tile.value, currency)}`,
    });

    g.appendChild(svgEl('rect', {
      x: (tile.x + gap / 2).toFixed(1),
      y: (tile.y + gap / 2).toFixed(1),
      width: tw.toFixed(1),
      height: th.toFixed(1),
      rx: 5,
      fill,
      'fill-opacity': '0.22',
      stroke: fill,
      'stroke-width': '1.25',
    }));
    const share = tile.pct != null ? `${Number(tile.pct).toFixed(1)}%` : '';

    if (tw > 68 && th > 34) {
      const label = (tile.label || shortAccount(tile.account) || '').slice(0, Math.floor(tw / 7.2));
      g.appendChild(svgEl('text', {
        class: 'ob-chart-label',
        x: (tile.x + 8).toFixed(1),
        y: (tile.y + 18).toFixed(1),
      }, [label]));
      if (th > 48) {
        const value = formatDecimal(tile.value, { compact: true });
        g.appendChild(svgEl('text', {
          class: 'ob-chart-sublabel',
          x: (tile.x + 8).toFixed(1),
          y: (tile.y + 33).toFixed(1),
        }, [share ? `${value} · ${share}` : value]));
      }
    }

    const hover = () => {
      const pct = share ? ` (${share})` : '';
      tip.replaceChildren(
        el('span', { class: 'mono', text: `${tile.account}: ${formatMoney(tile.value, currency)}${pct}` }),
        el('span', { class: 'text-muted', text: 'Click to filter Journal' }),
      );
    };
    g.addEventListener('mouseenter', hover);
    g.addEventListener('focus', hover);
    if (onAccountClick) {
      g.addEventListener('click', () => onAccountClick(tile.account));
      g.addEventListener('keydown', (e) => {
        if (e.key === 'Enter' || e.key === ' ') {
          e.preventDefault();
          onAccountClick(tile.account);
        }
      });
    }
    svg.appendChild(g);
  });

  return el('div', { class: 'ob-chart-box' }, svg, tip);
}

// 5. Account Mini-Dashboard Sparkline
export function renderAccountSparkline(points, { currency = 'USD' } = {}) {
  const pts = (points || [])
    .map((p) => {
      let v = null;
      if (p.balance && typeof p.balance === 'object') {
        v = numVal(p.balance.value);
        if (v === null && p.balance.units) {
          const vals = Object.values(p.balance.units);
          if (vals.length > 0) v = numVal(vals[0]);
        }
      } else {
        v = numVal(p.balance);
      }
      return { date: p.date, val: v };
    })
    .filter((p) => p.val !== null);

  if (pts.length < 2) {
    return el('div', { class: 'text-muted', text: 'Not enough data points for sparkline.' });
  }

  const W = 320;
  const H = 68;
  const pad = 6;
  const vals = pts.map((p) => p.val);
  const minV = Math.min(...vals);
  const maxV = Math.max(...vals);
  const span = maxV - minV || 1;

  const coords = pts.map((p, i) => [
    pad + (i / (pts.length - 1)) * (W - pad * 2),
    pad + (H - pad * 2) - ((p.val - minV) / span) * (H - pad * 2),
  ]);
  const lineD = coords.map(([x, y], i) => `${i === 0 ? 'M' : 'L'}${x.toFixed(1)},${y.toFixed(1)}`).join(' ');
  const areaD = `${lineD} L${coords[coords.length - 1][0].toFixed(1)},${H - pad} L${coords[0][0].toFixed(1)},${H - pad} Z`;

  const svg = svgEl('svg', {
    class: 'ob-svg-chart',
    viewBox: `0 0 ${W} ${H}`,
    role: 'img',
    'aria-label': `Account balance sparkline in ${currency}`,
  });
  svg.appendChild(svgEl('path', { class: 'ob-chart-area', d: areaD }));
  svg.appendChild(svgEl('path', { class: 'ob-chart-line', d: lineD }));
  return el('div', { class: 'ob-chart-box' }, svg);
}

// 6. Holdings Commodity Price History SVG Chart
export function renderPriceHistoryChart(points, { commodity = '', currency = 'USD' } = {}) {
  const pts = (points || [])
    .map((p) => ({ date: p.date || '', raw: p.price, val: numVal(p.price) }))
    .filter((p) => p.val !== null);

  if (pts.length === 0) {
    return el('div', { class: 'ob-empty', text: commodity ? `No price history for ${commodity} in ${currency}.` : 'Select a commodity to view price history.' });
  }

  const W = 640;
  const H = 200;
  const pad = { top: 14, right: 16, bottom: 26, left: 64 };
  const plotW = W - pad.left - pad.right;
  const plotH = H - pad.top - pad.bottom;

  const vals = pts.map((p) => p.val);
  const ticks = niceTicks(Math.min(...vals), Math.max(...vals), 4);
  const yMin = ticks[0];
  const yMax = ticks[ticks.length - 1];
  const ySpan = yMax - yMin || 1;

  const xOf = (i) => pad.left + (pts.length === 1 ? plotW / 2 : (i / (pts.length - 1)) * plotW);
  const yOf = (v) => pad.top + plotH - ((v - yMin) / ySpan) * plotH;

  const svg = svgEl('svg', {
    class: 'ob-svg-chart',
    viewBox: `0 0 ${W} ${H}`,
    role: 'img',
    'aria-label': `${commodity} price history in ${currency}`,
  });

  for (const t of ticks) {
    const y = yOf(t);
    svg.appendChild(svgEl('line', { class: 'ob-chart-grid', x1: pad.left, y1: y, x2: W - pad.right, y2: y }));
    svg.appendChild(svgEl('text', {
      class: 'ob-chart-axis',
      x: pad.left - 8,
      y: y + 3.5,
      'text-anchor': 'end',
    }, [formatDecimal(t, { decimals: 2 })]));
  }

  const coords = pts.map((p, i) => [xOf(i), yOf(p.val)]);
  const lineD = coords.map(([x, y], i) => `${i === 0 ? 'M' : 'L'}${x.toFixed(1)},${y.toFixed(1)}`).join(' ');
  const areaD = `${lineD} L${coords[coords.length - 1][0].toFixed(1)},${(pad.top + plotH).toFixed(1)} L${coords[0][0].toFixed(1)},${(pad.top + plotH).toFixed(1)} Z`;

  svg.appendChild(svgEl('path', { class: 'ob-chart-area', d: areaD }));
  svg.appendChild(svgEl('path', { class: 'ob-chart-line', d: lineD }));

  const labelCount = Math.min(5, pts.length);
  for (let k = 0; k < labelCount; k++) {
    const idx = labelCount === 1 ? 0 : Math.round((k / (labelCount - 1)) * (pts.length - 1));
    const anchor = k === 0 ? 'start' : k === labelCount - 1 ? 'end' : 'middle';
    svg.appendChild(svgEl('text', {
      class: 'ob-chart-axis',
      x: xOf(idx).toFixed(1),
      y: H - 6,
      'text-anchor': anchor,
    }, [pts[idx].date]));
  }

  const last = pts[pts.length - 1];
  const tip = el('div', { class: 'ob-chart-tooltip' },
    el('span', { class: 'mono', text: `${commodity} · Latest (${last.date}): ${formatMoney(last.raw, currency)}` }),
    el('span', { class: 'text-muted', text: `${pts.length} price points` }),
  );

  const hoverDot = svgEl('circle', {
    cx: coords[coords.length - 1][0],
    cy: coords[coords.length - 1][1],
    r: 3.5,
    fill: 'var(--ob-accent)',
    stroke: 'var(--ob-surface)',
    'stroke-width': 2,
  });
  svg.appendChild(hoverDot);

  const stepW = pts.length > 1 ? plotW / (pts.length - 1) : plotW;
  pts.forEach((p, i) => {
    const [cx, cy] = coords[i];
    const hit = svgEl('rect', {
      x: Math.max(pad.left, cx - stepW / 2),
      y: pad.top,
      width: Math.max(6, stepW),
      height: plotH,
      fill: 'transparent',
    });
    hit.addEventListener('mouseenter', () => {
      hoverDot.setAttribute('cx', cx.toFixed(1));
      hoverDot.setAttribute('cy', cy.toFixed(1));
      tip.replaceChildren(
        el('span', { class: 'mono', text: `${commodity} · ${p.date}: ${formatMoney(p.raw, currency)}` }),
        el('span', { class: 'text-muted', text: `${pts.length} price points` }),
      );
    });
    svg.appendChild(hit);
  });

  return el('div', { class: 'ob-chart-box' }, svg, tip);
}
