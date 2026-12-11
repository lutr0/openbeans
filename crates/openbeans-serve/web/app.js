// OpenBeans Embedded Responsive Web App
// Shell, Auth, Top Bar, Left Rail, Mobile Drawer, Docked Inspector,
// Ctrl+K Omnibox, Ctrl+N Quick-Add Modal, Keyboard Shortcuts, and Live Reload.

import {
  el,
  icon,
  apiJson,
  apiUrl,
  ApiError,
  formatDecimal,
  formatMoney,
  formatAmountObj,
  formatBalance,
  formatCount,
  formatLatency,
  debounce,
  toggleColorScheme,
  initSchemeSync,
  installDialogLightDismissFallback,
  formatUnifiedDiff,
  copyToClipboard,
  shortAccount,
  accountRootClass,
} from './dom.js';
import {
  renderOverview,
  renderJournal,
  renderAccounts,
  renderHoldings,
  renderQueries,
  renderLedger,
  renderTriage,
  renderImport,
} from './views.js';

const WORKSPACES = [
  { id: 'overview', key: '1', label: 'Overview', icon: 'overview' },
  { id: 'journal', key: '2', label: 'Journal', icon: 'journal' },
  { id: 'accounts', key: '3', label: 'Accounts', icon: 'accounts' },
  { id: 'holdings', key: '4', label: 'Holdings', icon: 'holdings' },
  { id: 'queries', key: '5', label: 'Queries', icon: 'queries' },
  { id: 'ledger', key: '6', label: 'Ledger & Stats', icon: 'ledger' },
  { id: 'triage', key: '7', label: 'Triage', icon: 'triage' },
  { id: 'import', key: '8', label: 'Import', icon: 'import' },
];

const WINDOWS = ['YTD', '1Y', '3Y', '5Y', '10Y', 'All'];
const MODES = [
  { id: 'market', label: 'Market' },
  { id: 'cost', label: 'At Cost' },
  { id: 'units', label: 'Units' },
];
const CURRENCIES = ['USD', 'EUR', 'GBP', 'CAD'];

const SAVED_VIEWS_KEY = 'openbeans-saved-views';
const DEFAULT_SAVED_VIEWS = [
  { id: 'builtin-pending', name: 'Pending (!)', filters: { flag: '!' } },
  { id: 'builtin-large', name: 'Large (> 500)', filters: { amount: '>=500' } },
];

function loadSavedViews() {
  try {
    const raw = localStorage.getItem(SAVED_VIEWS_KEY);
    if (!raw) return [...DEFAULT_SAVED_VIEWS];
    const parsed = JSON.parse(raw);
    if (Array.isArray(parsed)) return parsed;
  } catch (_) {
    // Ignore storage errors.
  }
  return [...DEFAULT_SAVED_VIEWS];
}

function persistSavedViews(views) {
  try {
    localStorage.setItem(SAVED_VIEWS_KEY, JSON.stringify(views));
  } catch (_) {
    // Ignore storage errors.
  }
}

const state = {
  authRequired: false,
  authenticated: true,
  readOnly: false,
  health: null,
  workspace: 'overview',
  windowKey: '1Y',
  mode: 'market',
  currency: 'USD',
  overviewTab: 'trends',
  inspectorOpen: false,
  selectedTxnId: null,
  savedViews: loadSavedViews(),
  quickAddMeta: null,
  journal: {
    q: '',
    account: '',
    amount: '',
    commodity: '',
    flag: '',
    from: '',
    to: '',
    limit: 100,
    offset: 0,
    accumulatedRows: [],
  },
  accounts: {
    tab: 'bs',
    multiyear: false,
    hideInactive: true,
    offset: 0,
    collapsed: new Set(),
    selectedMultiRow: null,
  },
  holdings: {
    commodity: '',
    offset: 0,
  },
  queries: {
    sql: 'SELECT account, sum(position) GROUP BY account ORDER BY account LIMIT 50',
    activeName: null,
    lastResult: null,
    lastQuery: '',
    autoRun: false,
  },
  ledgerTab: 'manifest',
  ledgerOffset: 0,
  triage: {
    rows: [],
    selectedIdx: 0,
    offset: 0,
    approveCurrent: null,
    moveSelection: null,
  },
  importState: {
    targetAccount: '',
    targetFile: '',
    parsed: null,
    preview: null,
  },
};

// Track active Blob URLs for PDF previews so they are always revoked when replaced or closed.
const activeInspectorBlobUrls = [];
let activeLightboxBlobUrl = null;
let workspaceAbort = null;
let inspectorAbort = null;
let pollTimer = null;

function revokeInspectorBlobs() {
  while (activeInspectorBlobUrls.length > 0) {
    URL.revokeObjectURL(activeInspectorBlobUrls.pop());
  }
}

function revokeLightboxBlob() {
  if (activeLightboxBlobUrl) {
    URL.revokeObjectURL(activeLightboxBlobUrl);
    activeLightboxBlobUrl = null;
  }
}

function toast(message, kind = 'info') {
  const region = document.getElementById('toast-region');
  if (!region) return;
  const cls = kind === 'error' ? 'ob-toast ob-toast--error' : kind === 'success' ? 'ob-toast ob-toast--success' : 'ob-toast';
  const node = el('div', { class: cls, text: message });
  region.appendChild(node);
  setTimeout(() => node.remove(), 4200);
}

function shiftDate(isoDate, yearsBack) {
  const m = String(isoDate || '').match(/^(\d{4})-(\d{2})-(\d{2})$/);
  if (!m) return '';
  const y = Number(m[1]) - yearsBack;
  const mo = Number(m[2]);
  const day = Math.min(Number(m[3]), new Date(Date.UTC(y, mo, 0)).getUTCDate());
  return `${String(y).padStart(4, '0')}-${String(mo).padStart(2, '0')}-${String(day).padStart(2, '0')}`;
}

function dateRange() {
  const to = (state.health && state.health.date_to) || new Date().toISOString().slice(0, 10);
  const earliest = (state.health && state.health.date_from) || '';
  if (state.windowKey === 'All') return { from: '', to: '' };
  if (state.windowKey === 'YTD') return { from: `${to.slice(0, 4)}-01-01`, to };
  const yrs = { '1Y': 1, '3Y': 3, '5Y': 5, '10Y': 10 }[state.windowKey];
  if (!yrs) return { from: earliest, to };
  return { from: shiftDate(to, yrs), to };
}

function resetJournalFilters() {
  state.journal.q = '';
  state.journal.account = '';
  state.journal.amount = '';
  state.journal.commodity = '';
  state.journal.flag = '';
  state.journal.from = '';
  state.journal.to = '';
  state.journal.offset = 0;
  state.journal.accumulatedRows = [];
}

function openJournal(filters = {}) {
  resetJournalFilters();
  Object.assign(state.journal, filters);
  state.workspace = 'journal';
  renderRail();
  renderTopbar();
  refreshWorkspace();
}

function setWorkspace(id) {
  state.workspace = id;
  const drawer = document.getElementById('mobile-nav-dialog');
  if (drawer && drawer.open) drawer.close();
  renderRail();
  renderTopbar();
  refreshWorkspace();
}

function pinCurrentJournalView() {
  const jf = state.journal;
  const parts = [];
  if (jf.account) parts.push(shortAccount(jf.account) || jf.account);
  if (jf.q) parts.push(`"${jf.q}"`);
  if (jf.flag) parts.push(`flag:${jf.flag}`);
  if (jf.amount) parts.push(`amt:${jf.amount}`);
  if (jf.commodity) parts.push(jf.commodity);
  if (jf.from || jf.to) parts.push(`${jf.from || '..'}..${jf.to || '..'}`);
  if (parts.length === 0) {
    toast('Apply at least one filter before pinning a view.', 'error');
    return;
  }
  const view = {
    id: `pin-${Date.now()}`,
    name: parts.join(' · ').slice(0, 32),
    filters: {
      q: jf.q,
      account: jf.account,
      amount: jf.amount,
      commodity: jf.commodity,
      flag: jf.flag,
      from: jf.from,
      to: jf.to,
    },
  };
  state.savedViews = [...state.savedViews, view];
  persistSavedViews(state.savedViews);
  renderRail();
  toast(`Pinned view "${view.name}".`, 'success');
}

async function ensureQuickAddMeta(signal = undefined) {
  if (state.quickAddMeta) return state.quickAddMeta;
  try {
    const meta = await apiJson('api/quick-add/meta', { signal });
    state.quickAddMeta = meta;
    return meta;
  } catch (_) {
    return null;
  }
}

const ctx = {
  state,
  dateRange,
  setWorkspace,
  openJournal,
  resetJournalFilters,
  pinCurrentJournalView,
  inspectTransaction,
  refreshWorkspace,
  loadHealth,
  ensureQuickAddMeta,
  toast,
};

// ============================================================================
// AUTH GATE
// ============================================================================
function showAuthGate(message = '') {
  const shell = document.getElementById('app-shell');
  const gate = document.getElementById('auth-gate');
  shell.hidden = true;
  gate.hidden = false;

  const input = el('input', {
    type: 'password',
    class: 'ob-input mono',
    placeholder: 'Paste access token...',
    autocomplete: 'current-password',
    required: true,
    'aria-label': 'Access token',
  });
  const errBox = el('div', { class: 'ob-banner ob-banner--error', hidden: !message, text: message });
  const submitBtn = el('button', { type: 'submit', class: 'ob-btn ob-btn--primary', text: 'Unlock Ledger' });

  const form = el('form', { class: 'ob-auth-card' },
    el('div', { class: 'ob-auth-brand' },
      el('div', { class: 'ob-brand-badge' }, icon('bean', 18)),
      el('div', {},
        el('h1', { class: 'ob-card-title', text: 'OpenBeans' }),
        el('div', { class: 'ob-card-sub', text: 'Token authentication required' }),
      ),
    ),
    errBox,
    el('div', { class: 'ob-field' },
      el('label', { class: 'ob-field-label', text: 'Access Token' }),
      input,
    ),
    submitBtn,
  );

  form.addEventListener('submit', async (e) => {
    e.preventDefault();
    const token = input.value.trim();
    if (!token) return;
    submitBtn.disabled = true;
    errBox.hidden = true;
    try {
      await apiJson('api/auth/login', { method: 'POST', body: { token } });
      state.authenticated = true;
      gate.hidden = true;
      shell.hidden = false;
      await bootstrapAuthenticated();
    } catch (err) {
      errBox.textContent = err.message || 'Invalid token';
      errBox.hidden = false;
    } finally {
      submitBtn.disabled = false;
    }
  });

  gate.replaceChildren(form);
  setTimeout(() => input.focus(), 10);
}

async function logout() {
  try {
    await apiJson('api/auth/logout', { method: 'POST', body: {} });
  } catch (_) {
    // Proceed to gate regardless.
  }
  state.authenticated = false;
  if (pollTimer) {
    clearInterval(pollTimer);
    pollTimer = null;
  }
  showAuthGate('Signed out.');
}

// ============================================================================
// RAIL & MOBILE DRAWER
// ============================================================================
function buildNavContent(forMobile = false) {
  const h = state.health || {};
  const ledgerName = h.ledger_name || 'ledger.beancount';
  const baseCcy = h.currency || state.currency || 'USD';
  const flagged = h.flagged_count || 0;
  const diagErrors = (h.counts && (h.counts.errors || h.counts.diagnostics)) || 0;
  const attention = Boolean(h.attention);

  const brand = forMobile
    ? null
    : el('div', { class: 'ob-rail-brand' },
        el('div', { class: 'ob-brand-badge' }, icon('bean', 16)),
        el('span', { class: 'ob-brand-name', text: 'OpenBeans' }),
        el('span', { class: 'ob-currency-pill', text: baseCcy }),
      );

  const fileRow = el('div', { class: 'ob-rail-file-wrap' },
    el('button', {
      type: 'button',
      class: 'ob-rail-file',
      title: ledgerName,
      onClick: () => setWorkspace('ledger'),
    },
      el('span', { class: `ob-dot ${attention || diagErrors > 0 ? 'ob-dot--amber' : 'ob-dot--green'}` }),
      el('span', { class: 'ob-rail-file-name', text: ledgerName }),
    ),
  );

  const navItems = WORKSPACES.map((ws) => {
    let badge = null;
    if (ws.id === 'triage' && flagged > 0) {
      badge = el('span', { class: 'ob-nav-badge', text: formatCount(flagged) });
    } else if (ws.id === 'ledger' && attention) {
      badge = el('span', { class: 'ob-nav-badge ob-nav-badge--err', text: '!' });
    }
    return el('button', {
      type: 'button',
      class: `ob-nav-item${state.workspace === ws.id ? ' is-active' : ''}`,
      'aria-current': state.workspace === ws.id ? 'page' : null,
      onClick: () => setWorkspace(ws.id),
    },
      icon(ws.icon, 15),
      el('span', { class: 'ob-nav-item-label', text: ws.label }),
      badge,
      !forMobile ? el('kbd', { class: 'ob-kbd', text: ws.key }) : null,
    );
  });

  const savedNodes = state.savedViews.length > 0
    ? [
        el('div', { class: 'ob-rail-sep' }),
        el('div', { class: 'ob-rail-section-label', text: 'Saved Views' }),
        ...state.savedViews.map((sv) =>
          el('div', { class: 'ob-saved-item' },
            el('button', {
              type: 'button',
              class: 'ob-saved-btn',
              onClick: () => {
                const drawer = document.getElementById('mobile-nav-dialog');
                if (drawer && drawer.open) drawer.close();
                openJournal(sv.filters || {});
              },
            },
              icon('pin', 13),
              el('span', { class: 'ob-nav-item-label', text: sv.name }),
            ),
            !String(sv.id || '').startsWith('builtin-')
              ? el('button', {
                  type: 'button',
                  class: 'ob-saved-del',
                  'aria-label': `Remove saved view ${sv.name}`,
                  onClick: () => {
                    state.savedViews = state.savedViews.filter((x) => x.id !== sv.id);
                    persistSavedViews(state.savedViews);
                    renderRail();
                  },
                }, icon('close', 12))
              : null,
          ),
        ),
      ]
    : [];

  const scrollArea = el('nav', { class: 'ob-rail-scroll', 'aria-label': 'Workspaces' },
    el('div', { class: 'ob-rail-section-label', text: 'Workspaces' }),
    ...navItems,
    ...savedNodes,
  );

  const actions = el('div', { class: 'ob-rail-actions' },
    el('button', {
      type: 'button',
      class: 'ob-rail-cta',
      disabled: state.readOnly,
      title: state.readOnly ? 'Disabled in read-only mode' : 'Quick-Add a new transaction (Ctrl+N)',
      onClick: () => {
        const drawer = document.getElementById('mobile-nav-dialog');
        if (drawer && drawer.open) drawer.close();
        openQuickAdd();
      },
    },
      icon('plus', 14),
      el('span', { class: 'ob-nav-item-label', text: 'New Transaction' }),
      !forMobile ? el('kbd', { class: 'ob-kbd', text: 'Ctrl+N' }) : null,
    ),
  );

  const totalEntries = (h.counts && h.counts.total) || 0;
  const elapsed = h.load_metrics && h.load_metrics.elapsed_us;
  const telemetry = el('div', { class: 'ob-rail-telemetry', role: 'status' },
    el('div', { class: 'ob-telemetry-row' },
      el('span', { text: `${formatCount(totalEntries)} entries` }),
      el('span', { class: 'mono', text: `rev #${h.revision ?? 0}` }),
    ),
    el('div', { class: 'ob-telemetry-row' },
      el('span', { class: 'text-muted', text: h.version ? `v${h.version}` : 'OpenBeans' }),
      elapsed != null ? el('span', { class: 'ob-telemetry-latency', text: formatLatency(elapsed) }) : null,
    ),
  );

  return [brand, fileRow, scrollArea, actions, telemetry];
}

function renderRail() {
  const rail = document.getElementById('rail');
  if (rail) rail.replaceChildren(...buildNavContent(false).filter(Boolean));
  const mobileBody = document.getElementById('mobile-nav-body');
  if (mobileBody) mobileBody.replaceChildren(...buildNavContent(true).filter(Boolean));
}

// ============================================================================
// TOP BAR
// ============================================================================
function renderTopbar() {
  const topbar = document.getElementById('topbar');
  if (!topbar) return;

  const menuBtn = el('button', {
    type: 'button',
    class: 'ob-icon-btn',
    'aria-label': 'Open navigation menu',
    onClick: () => {
      if (window.matchMedia('(min-width: 960px)').matches) {
        const collapsed = document.getElementById('app-shell').classList.toggle('rail-collapsed');
        menuBtn.setAttribute('aria-expanded', String(!collapsed));
        return;
      }
      renderRail();
      const drawer = document.getElementById('mobile-nav-dialog');
      if (drawer && !drawer.open) drawer.showModal();
    },
  }, icon('menu', 16));

  const windowSeg = el('div', { class: 'ob-seg', role: 'group', 'aria-label': 'Time window' },
    WINDOWS.map((w) =>
      el('button', {
        type: 'button',
        class: `ob-seg-btn${state.windowKey === w ? ' is-active' : ''}`,
        'aria-pressed': state.windowKey === w ? 'true' : 'false',
        text: w,
        onClick: () => {
          state.windowKey = w;
          state.journal.from = '';
          state.journal.to = '';
          state.journal.offset = 0;
          state.accounts.offset = 0;
          state.holdings.offset = 0;
          renderTopbar();
          refreshWorkspace();
        },
      }),
    ),
  );

  const ccySet = new Set(CURRENCIES);
  if (state.health && state.health.currency) ccySet.add(state.health.currency);
  const ccyList = Array.from(ccySet);

  const modeSelect = el('select', { class: 'ob-select', 'aria-label': 'Valuation mode' },
    MODES.map((m) => el('option', { value: m.id, text: m.label, selected: state.mode === m.id })),
  );
  modeSelect.addEventListener('change', () => {
    state.mode = modeSelect.value;
    state.accounts.offset = 0;
    state.holdings.offset = 0;
    renderTopbar();
    refreshWorkspace();
  });

  const ccySelect = el('select', { class: 'ob-select mono', 'aria-label': 'Reporting currency', disabled: state.mode === 'units' },
    ccyList.map((c) => el('option', { value: c, text: c, selected: state.currency === c })),
  );
  ccySelect.addEventListener('change', () => {
    state.currency = ccySelect.value;
    state.accounts.offset = 0;
    state.holdings.offset = 0;
    refreshWorkspace();
  });

  const omniBtn = el('button', {
    type: 'button',
    class: 'ob-omnibox-trigger',
    'aria-label': 'Search anything',
    onClick: () => openOmnibox(),
  },
    icon('search', 14),
    el('span', { class: 'ob-omnibox-trigger-text', text: 'Search anything...' }),
    el('kbd', { class: 'ob-kbd', text: 'Ctrl+K' }),
  );

  const inspectorBtn = el('button', {
    type: 'button',
    class: `ob-icon-btn${state.inspectorOpen ? ' is-active' : ''}`,
    title: 'Toggle Source & Receipt Inspector (Ctrl+E)',
    'aria-label': 'Toggle Source Inspector',
    'aria-pressed': state.inspectorOpen ? 'true' : 'false',
    onClick: () => toggleInspector(),
  }, icon('inspector', 15));

  const themeBtn = el('button', {
    type: 'button',
    class: 'ob-icon-btn',
    title: 'Toggle Light / Dark theme (Ctrl+T)',
    'aria-label': 'Toggle color theme',
    onClick: () => toggleColorScheme(),
  },
    el('span', { class: 'theme-icon-dark' }, icon('sun', 15), el('span', { class: 'sr-only', text: 'Switch to light theme' })),
    el('span', { class: 'theme-icon-light' }, icon('moon', 15), el('span', { class: 'sr-only', text: 'Switch to dark theme' })),
  );

  const readOnlyBadge = state.readOnly
    ? el('span', { class: 'ob-pill ob-pill--readonly', title: 'Server started with --read-only' }, icon('lock', 12), 'Read-Only')
    : null;

  const logoutBtn = state.authRequired
    ? el('button', {
        type: 'button',
        class: 'ob-icon-btn',
        title: 'Sign out',
        'aria-label': 'Sign out',
        onClick: logout,
      }, icon('logout', 15))
    : null;

  topbar.replaceChildren(
    el('div', { class: 'ob-topbar-left' }, menuBtn, windowSeg, modeSelect, ccySelect),
    el('div', { class: 'ob-topbar-right' }, readOnlyBadge, omniBtn, inspectorBtn, themeBtn, logoutBtn),
  );
}

// ============================================================================
// WORKSPACE ROUTER
// ============================================================================
async function refreshWorkspace() {
  const root = document.getElementById('workspace');
  if (!root) return;
  if (workspaceAbort) workspaceAbort.abort();
  workspaceAbort = new AbortController();
  const signal = workspaceAbort.signal;

  const map = {
    overview: renderOverview,
    journal: renderJournal,
    accounts: renderAccounts,
    holdings: renderHoldings,
    queries: renderQueries,
    ledger: renderLedger,
    triage: renderTriage,
    import: renderImport,
  };
  const fn = map[state.workspace] || renderOverview;
  try {
    await fn(root, ctx, signal);
  } catch (err) {
    if (err instanceof ApiError && err.status === 401) {
      showAuthGate('Session expired. Please sign in again.');
    }
  }
}

// ============================================================================
// DOCKED RIGHT-HAND SOURCE & RECEIPT INSPECTOR (Ctrl+E)
// ============================================================================
function toggleInspector(force = null) {
  state.inspectorOpen = force !== null ? force : !state.inspectorOpen;
  const panel = document.getElementById('inspector');
  if (panel) {
    panel.hidden = !state.inspectorOpen;
    if (!state.inspectorOpen) {
      revokeInspectorBlobs();
    } else if (!state.selectedTxnId) {
      renderInspectorEmpty(panel);
    } else {
      loadInspectorTxn(state.selectedTxnId);
    }
  }
  renderTopbar();
}

function renderInspectorEmpty(panel) {
  panel.replaceChildren(
    el('div', { class: 'ob-inspector-head' },
      el('h2', { class: 'ob-card-title', text: 'Source & Receipt Inspector' }),
      el('button', { type: 'button', class: 'ob-icon-btn', 'aria-label': 'Close inspector', onClick: () => toggleInspector(false) }, icon('close', 14)),
    ),
    el('div', { class: 'ob-empty', text: 'Select any transaction in Overview, Journal, or Triage to inspect its postings, .beancount source, and receipts.' }),
  );
}

async function inspectTransaction(txnId) {
  state.selectedTxnId = txnId;
  state.inspectorOpen = true;
  const panel = document.getElementById('inspector');
  if (panel) panel.hidden = false;
  renderTopbar();
  await loadInspectorTxn(txnId);
}

async function loadInspectorTxn(txnId) {
  const panel = document.getElementById('inspector');
  if (!panel) return;
  if (inspectorAbort) inspectorAbort.abort();
  inspectorAbort = new AbortController();
  const signal = inspectorAbort.signal;

  revokeInspectorBlobs();

  panel.replaceChildren(
    el('div', { class: 'ob-inspector-head' },
      el('h2', { class: 'ob-card-title', text: 'Loading transaction...' }),
      el('button', { type: 'button', class: 'ob-icon-btn', 'aria-label': 'Close inspector', onClick: () => toggleInspector(false) }, icon('close', 14)),
    ),
  );

  try {
    const tx = await apiJson(`api/txn/${encodeURIComponent(txnId)}`, { signal });
    if (signal.aborted) return;

    const head = el('div', { class: 'ob-inspector-head' },
      el('div', {},
        el('h2', { class: 'ob-card-title', text: tx.payee || tx.narration || 'Transaction' }),
        el('div', { class: 'ob-card-sub mono', text: `${tx.date} · flag ${tx.flag || '*'}` }),
      ),
      el('button', { type: 'button', class: 'ob-icon-btn', 'aria-label': 'Close inspector', onClick: () => toggleInspector(false) }, icon('close', 14)),
    );

    const body = el('div', { class: 'ob-inspector-body' });

    if (tx.narration) {
      body.appendChild(el('div', { class: 'text-secondary', text: tx.narration }));
    }

    // Clickable tags & links
    if ((tx.tags && tx.tags.length > 0) || (tx.links && tx.links.length > 0)) {
      body.appendChild(
        el('div', { class: 'ob-toolbar' },
          (tx.tags || []).map((t) =>
            el('button', {
              type: 'button',
              class: 'ob-tag',
              text: `#${t}`,
              onClick: () => openJournal({ q: `#${t}` }),
            }),
          ),
          (tx.links || []).map((l) =>
            el('button', {
              type: 'button',
              class: 'ob-pill mono',
              text: `^${l}`,
              onClick: () => openJournal({ q: `^${l}` }),
            }),
          ),
        ),
      );
    }

    // Postings legs
    const legs = (tx.postings || []).map((p) => {
      const extras = [];
      if (p.cost) {
        const { unit_cost, total_cost, date, label } = p.cost;
        const cost = [unit_cost && formatAmountObj(unit_cost), total_cost && `total ${formatAmountObj(total_cost)}`, date, label].filter(Boolean);
        if (cost.length) extras.push(`{${cost.join(', ')}}`);
      }
      if (p.price) extras.push(`${p.price.is_total ? '@@' : '@'} ${formatAmountObj(p.price.amount)}`);
      if (p.inferred) extras.push('inferred');
      return el('tr', {},
        el('td', {},
          el('button', {
            type: 'button',
            class: `ob-link-btn mono ${accountRootClass(p.account)}`,
            text: p.account,
            onClick: () => openJournal({ account: p.account }),
          }),
          extras.length > 0 ? el('div', { class: 'text-muted mono', text: extras.join(' · ') }) : null,
        ),
        el('td', { class: 'ob-amount text-right ob-cell-nowrap', text: formatAmountObj(p.units) }),
      );
    });

    body.appendChild(
      el('section', {},
        el('div', { class: 'ob-rail-section-label', text: 'Postings' }),
        el('div', { class: 'table-wrapper table-wrapper--compact', tabindex: '0', role: 'region', 'aria-label': 'Transaction postings' },
          el('table', { class: 'ob-table' },
            el('thead', {}, el('tr', {}, el('th', { scope: 'col', text: 'Account' }), el('th', { scope: 'col', class: 'text-right', text: 'Units' }))),
            el('tbody', {}, legs),
          ),
        ),
      ),
    );

    // Metadata
    const metaEntries = tx.metadata || [];
    if (metaEntries.length > 0) {
      body.appendChild(
        el('section', {},
          el('div', { class: 'ob-rail-section-label', text: 'Metadata' }),
          el('div', { class: 'ob-kv-grid mono' },
            metaEntries.flatMap(([k, v]) => [
              el('span', { class: 'ob-kv-key', text: k }),
              el('span', { text: v }),
            ]),
          ),
        ),
      );
    }

    // Verbatim .beancount source with line numbers
    if (tx.source && tx.source.raw_text) {
      const startLine = Number(tx.source.line || 1);
      const srcLines = String(tx.source.raw_text).split('\n');
      const refText = `${tx.source.file || 'ledger.beancount'}:${startLine}`;
      const sourceBox = el('div', { class: 'ob-source', role: 'region', 'aria-label': 'Beancount source', tabindex: '0' },
        srcLines.map((line, i) =>
          el('div', { class: 'ob-source-line' },
            el('span', { class: 'ob-source-ln', text: String(startLine + i) }),
            el('span', { text: line }),
          ),
        ),
      );
      body.appendChild(
        el('section', {},
          el('div', { class: 'ob-card-head' },
            el('span', { class: 'ob-rail-section-label mono', text: refText }),
            el('button', {
              type: 'button',
              class: 'ob-btn ob-btn--sm',
              onClick: () => copyToClipboard(tx.source.raw_text).then(() => toast('Source copied.', 'success')).catch(() => {}),
            }, icon('copy', 12), 'Copy'),
          ),
          sourceBox,
        ),
      );
    }

    // Attachments (Images direct URL, PDFs via same-origin fetch -> Blob URL)
    const attachments = tx.attachments || [];
    if (attachments.length > 0) {
      const attSection = el('section', { class: 'ob-budget-list' },
        el('div', { class: 'ob-rail-section-label', text: `Attachments (${attachments.length})` }),
      );

      for (const att of attachments) {
        const bytesUrl = apiUrl(`api/attachments/${encodeURIComponent(tx.id)}/${att.idx}`);
        const card = el('div', { class: 'ob-attachment-card' },
          el('div', { class: 'ob-attachment-head' },
            el('span', { class: 'mono ob-cell-truncate', text: att.label || `Attachment #${att.idx}` }),
            el('span', {
              class: att.status === 'Found' ? 'ob-pill ob-pill--green' : 'ob-pill ob-pill--red',
              text: att.status || 'Unknown',
            }),
          ),
        );

        if (att.status === 'Found') {
          if (att.kind === 'Image') {
            const img = el('img', {
              class: 'ob-attachment-img',
              src: bytesUrl,
              alt: att.label || 'Receipt image',
              loading: 'lazy',
              onClick: () => openLightboxImage(bytesUrl, att.label || 'Attachment'),
            });
            card.appendChild(img);
          } else if (att.kind === 'Pdf') {
            const slot = el('div', { class: 'ob-empty', text: 'Loading PDF preview...' });
            card.appendChild(slot);
            // Server sets X-Frame-Options: DENY, so fetch bytes and display via Blob URL.
            fetch(bytesUrl, { credentials: 'same-origin', signal })
              .then((resp) => {
                if (!resp.ok) throw new Error(`HTTP ${resp.status}`);
                return resp.blob();
              })
              .then((blob) => {
                if (signal.aborted) return;
                const blobUrl = URL.createObjectURL(blob);
                activeInspectorBlobUrls.push(blobUrl);
                const iframe = el('iframe', {
                  class: 'ob-attachment-pdf',
                  src: blobUrl,
                  title: att.label || 'PDF attachment',
                });
                const expandBtn = el('button', {
                  type: 'button',
                  class: 'ob-btn ob-btn--sm',
                  text: 'Open larger PDF',
                  onClick: () => openLightboxPdf(bytesUrl, att.label || 'PDF Attachment'),
                });
                slot.replaceWith(iframe, el('div', { class: 'ob-attachment-head' }, expandBtn));
              })
              .catch((err) => {
                if (!signal.aborted) {
                  slot.textContent = `Could not load PDF preview (${err.message}).`;
                }
              });
          } else {
            card.appendChild(
              el('div', { class: 'ob-attachment-head' },
                el('a', { class: 'ob-btn ob-btn--sm', href: bytesUrl, download: att.label || 'attachment' }, icon('download', 13), 'Download'),
              ),
            );
          }
        }
        attSection.appendChild(card);
      }
      body.appendChild(attSection);
    }

    panel.replaceChildren(head, body);
  } catch (err) {
    if (!signal.aborted) {
      panel.replaceChildren(
        el('div', { class: 'ob-inspector-head' },
          el('h2', { class: 'ob-card-title', text: 'Inspector Error' }),
          el('button', { type: 'button', class: 'ob-icon-btn', 'aria-label': 'Close inspector', onClick: () => toggleInspector(false) }, icon('close', 14)),
        ),
        el('div', { class: 'ob-inspector-body' },
          el('div', { class: 'ob-banner ob-banner--error', text: err.message || 'Failed to load transaction.' }),
        ),
      );
    }
  }
}

function openLightboxImage(src, title) {
  revokeLightboxBlob();
  const dlg = document.getElementById('lightbox-dialog');
  const titleEl = document.getElementById('lightbox-title');
  const bodyEl = document.getElementById('lightbox-body');
  if (!dlg || !bodyEl) return;
  titleEl.textContent = title;
  bodyEl.replaceChildren(el('img', { src, alt: title }));
  if (!dlg.open) dlg.showModal();
}

async function openLightboxPdf(url, title) {
  revokeLightboxBlob();
  const dlg = document.getElementById('lightbox-dialog');
  const titleEl = document.getElementById('lightbox-title');
  const bodyEl = document.getElementById('lightbox-body');
  if (!dlg || !bodyEl) return;
  titleEl.textContent = title;
  bodyEl.replaceChildren(el('div', { class: 'ob-empty', text: 'Loading PDF...' }));
  if (!dlg.open) dlg.showModal();
  try {
    const resp = await fetch(url, { credentials: 'same-origin' });
    if (!resp.ok) throw new Error(`HTTP ${resp.status}`);
    const blob = await resp.blob();
    activeLightboxBlobUrl = URL.createObjectURL(blob);
    bodyEl.replaceChildren(el('iframe', { src: activeLightboxBlobUrl, title }));
  } catch (err) {
    bodyEl.replaceChildren(el('div', { class: 'ob-banner ob-banner--error', text: err.message || 'Failed to load PDF' }));
  }
}

// ============================================================================
// GLOBAL Ctrl+K OMNIBOX
// ============================================================================
function openOmnibox() {
  const dlg = document.getElementById('omnibox-dialog');
  const root = document.getElementById('omnibox-root');
  if (!dlg || !root) return;

  let items = [];
  let activeIdx = 0;
  let omniAbort = null;

  const input = el('input', {
    type: 'search',
    class: 'ob-omni-input',
    placeholder: 'Search transactions, accounts, payees, queries, #tags, or amounts...',
    autofocus: true,
    'aria-label': 'Omnibox search',
  });
  const resultsEl = el('div', { class: 'ob-omni-results', role: 'listbox' });

  function renderItems() {
    if (items.length === 0) {
      resultsEl.replaceChildren(el('div', { class: 'ob-empty', text: 'No matching results.' }));
      return;
    }
    const nodes = [];
    let lastGroup = null;
    items.forEach((it, idx) => {
      if (it.group !== lastGroup) {
        lastGroup = it.group;
        nodes.push(el('div', { class: 'ob-omni-group-title', text: it.group }));
      }
      nodes.push(
        el('button', {
          type: 'button',
          role: 'option',
          'aria-selected': idx === activeIdx ? 'true' : 'false',
          class: `ob-omni-item${idx === activeIdx ? ' is-active' : ''}`,
          onClick: () => {
            dlg.close();
            it.run();
          },
        },
          el('span', { class: 'ob-cell-truncate', text: it.label }),
          it.meta ? el('span', { class: 'text-muted mono ob-cell-nowrap', text: it.meta }) : null,
        ),
      );
    });
    resultsEl.replaceChildren(...nodes);
  }

  function setDefaultItems() {
    items = WORKSPACES.map((ws) => ({
      group: 'Jump to Workspace',
      label: ws.label,
      meta: `Key ${ws.key}`,
      run: () => setWorkspace(ws.id),
    }));
    if (!state.readOnly) {
      items.push({
        group: 'Actions',
        label: 'Quick-Add New Transaction',
        meta: 'Ctrl+N',
        run: () => openQuickAdd(),
      });
    }
    activeIdx = 0;
    renderItems();
  }

  const doSearch = debounce(async () => {
    const q = input.value.trim();
    if (!q) {
      setDefaultItems();
      return;
    }
    if (omniAbort) omniAbort.abort();
    omniAbort = new AbortController();
    try {
      const res = await apiJson('api/omnibox', { query: { q, limit: 20 }, signal: omniAbort.signal });
      const next = [];
      for (const acct of res.accounts || []) {
        next.push({ group: 'Accounts', label: acct, meta: 'Account', run: () => openJournal({ account: acct }) });
      }
      for (const payee of res.payees || []) {
        next.push({ group: 'Payees', label: payee, meta: 'Payee', run: () => openJournal({ q: payee }) });
      }
      for (const qObj of res.queries || []) {
        next.push({
          group: 'Saved Queries',
          label: qObj.name,
          meta: 'Run BQL',
          run: () => {
            state.queries.activeName = qObj.name;
            state.queries.sql = qObj.query_string;
            state.queries.autoRun = true;
            setWorkspace('queries');
          },
        });
      }
      for (const tag of res.tags || []) {
        next.push({ group: 'Tags', label: `#${tag}`, meta: 'Tag', run: () => openJournal({ q: `#${tag}` }) });
      }
      for (const tx of res.transactions || []) {
        next.push({
          group: 'Transactions',
          label: [tx.payee, tx.narration].filter(Boolean).join(' · ') || '(untitled)',
          meta: tx.date,
          run: () => {
            inspectTransaction(tx.id);
          },
        });
      }
      items = next;
      activeIdx = 0;
      renderItems();
    } catch (err) {
      if (!omniAbort.signal.aborted) {
        resultsEl.replaceChildren(el('div', { class: 'ob-banner ob-banner--error', text: err.message || 'Search failed' }));
      }
    }
  }, 150);

  input.addEventListener('input', doSearch);
  input.addEventListener('keydown', (e) => {
    if (e.key === 'ArrowDown') {
      e.preventDefault();
      if (items.length > 0) {
        activeIdx = (activeIdx + 1) % items.length;
        renderItems();
      }
    } else if (e.key === 'ArrowUp') {
      e.preventDefault();
      if (items.length > 0) {
        activeIdx = (activeIdx - 1 + items.length) % items.length;
        renderItems();
      }
    } else if (e.key === 'Enter' && items[activeIdx]) {
      e.preventDefault();
      dlg.close();
      items[activeIdx].run();
    }
  });

  root.replaceChildren(
    el('div', { class: 'ob-omni-input-row' },
      icon('search', 16),
      input,
      el('button', { type: 'button', class: 'ob-icon-btn', 'aria-label': 'Close omnibox', onClick: () => dlg.close() }, icon('close', 14)),
    ),
    resultsEl,
  );

  setDefaultItems();
  if (!dlg.open) dlg.showModal();
  input.focus();
}

// ============================================================================
// GLOBAL Ctrl+N QUICK-ADD TRANSACTION MODAL
// ============================================================================
function checkPostingsBalance(postings, defaultCcy) {
  let emptyCount = 0;
  const sums = new Map();
  for (const p of postings) {
    if (!p.account.trim()) continue;
    const raw = (p.amount || '').trim();
    if (!raw) {
      emptyCount += 1;
      continue;
    }
    const m = raw.match(/^([+-]?)(\d+)(?:\.(\d+))?$/);
    if (!m) return { ok: false, label: `Invalid number "${raw}"` };
    const sign = m[1] === '-' ? -1n : 1n;
    const frac = (m[3] || '').slice(0, 6).padEnd(6, '0');
    const scaled = sign * (BigInt(m[2]) * 1000000n + BigInt(frac));
    const ccy = (p.commodity || defaultCcy || 'USD').trim().toUpperCase();
    sums.set(ccy, (sums.get(ccy) || 0n) + scaled);
  }
  if (emptyCount === 1) return { ok: true, label: 'Balanced (1 auto-inferred leg)' };
  if (emptyCount > 1) return { ok: false, label: `${emptyCount} blank legs (at most 1 allowed)` };
  const residual = [];
  for (const [ccy, val] of sums.entries()) {
    if (val !== 0n) {
      const sign = val < 0n ? '-' : '+';
      const abs = val < 0n ? -val : val;
      const whole = abs / 1000000n;
      const frac = (abs % 1000000n).toString().padStart(6, '0').slice(0, 2);
      residual.push(`${sign}${whole}.${frac} ${ccy}`);
    }
  }
  if (residual.length === 0 && sums.size > 0) return { ok: true, label: 'Balanced (0.00)' };
  if (sums.size === 0) return { ok: false, label: 'Enter at least one posting amount' };
  return { ok: false, label: `Out of balance: ${residual.join(', ')}` };
}

async function openQuickAdd() {
  if (state.readOnly) {
    toast('Quick-Add is disabled in read-only mode.', 'error');
    return;
  }
  const dlg = document.getElementById('quick-add-dialog');
  const root = document.getElementById('quick-add-root');
  if (!dlg || !root) return;

  root.replaceChildren(
    el('div', { class: 'ob-modal-head' },
      el('h1', { id: 'quick-add-title', class: 'ob-modal-title', text: 'Quick-Add Transaction' }),
      el('button', { type: 'button', class: 'ob-icon-btn', 'aria-label': 'Close', onClick: () => dlg.close() }, icon('close', 14)),
    ),
    el('div', { class: 'ob-modal-body' }, el('div', { class: 'ob-empty', text: 'Loading ledger metadata...' })),
  );
  if (!dlg.open) dlg.showModal();

  const meta = await ensureQuickAddMeta();
  const ccy = (meta && meta.currency) || state.currency || 'USD';
  const defaultDate = (meta && meta.default_date) || new Date().toISOString().slice(0, 10);
  const learned = (meta && meta.learned_payees) || {};

  const draft = {
    date: defaultDate,
    flag: '*',
    payee: '',
    narration: '',
    tags: '',
    targetFile: (meta && meta.default_target_file) || '',
    postings: [
      { account: (meta && meta.default_account) || '', amount: '', commodity: ccy },
      { account: '', amount: '', commodity: ccy },
    ],
  };

  let previewObj = null;
  let previewVersion = 0;

  const payeesList = el('datalist', { id: 'qa-payees-list' },
    ((meta && meta.payees) || []).map((p) => el('option', { value: p })),
  );
  const acctsList = el('datalist', { id: 'qa-accounts-list' },
    ((meta && meta.accounts) || []).map((a) => el('option', { value: a })),
  );

  const dateInput = el('input', { type: 'date', class: 'ob-input mono', value: draft.date, autofocus: true, 'aria-label': 'Date' });
  const flagSelect = el('select', { class: 'ob-select mono', 'aria-label': 'Flag' },
    el('option', { value: '*', text: '* Cleared', selected: true }),
    el('option', { value: '!', text: '! Pending' }),
  );
  const payeeInput = el('input', { type: 'text', class: 'ob-input', list: 'qa-payees-list', placeholder: 'e.g. Trader Joe\'s', 'aria-label': 'Payee' });
  const narrInput = el('input', { type: 'text', class: 'ob-input', placeholder: 'Weekly groceries', 'aria-label': 'Narration' });
  const tagsInput = el('input', { type: 'text', class: 'ob-input mono', placeholder: 'groceries, household', 'aria-label': 'Tags (comma separated)' });
  const fileSelect = el('select', { class: 'ob-select mono', 'aria-label': 'Target file' },
    ((meta && meta.target_files) || []).map((tf) =>
      el('option', { value: tf.id, text: tf.path, selected: tf.id === draft.targetFile }),
    ),
  );

  const postingsHost = el('div', { class: 'ob-budget-list' });
  const balancePill = el('span', { class: 'ob-pill mono' });
  const diffHost = el('div', {});
  const saveBtn = el('button', { type: 'button', class: 'ob-btn ob-btn--primary', text: 'Save Transaction', disabled: true });

  function invalidatePreview() {
    previewVersion += 1;
    previewObj = null;
    saveBtn.disabled = true;
    diffHost.replaceChildren();
  }

  for (const field of [dateInput, flagSelect, payeeInput, narrInput, tagsInput, fileSelect]) {
    field.addEventListener('input', invalidatePreview);
  }

  function updateBalanceUi() {
    const res = checkPostingsBalance(draft.postings, ccy);
    balancePill.className = res.ok ? 'ob-pill ob-pill--green mono' : 'ob-pill ob-pill--amber mono';
    balancePill.textContent = res.label;
  }

  function renderPostings() {
    postingsHost.replaceChildren(
      ...draft.postings.map((p, idx) => {
        const acctIn = el('input', {
          type: 'text',
          class: 'ob-input mono',
          list: 'qa-accounts-list',
          placeholder: idx === 0 ? 'Assets:US:Checking' : 'Expenses:Food:Groceries',
          value: p.account,
          'aria-label': `Posting ${idx + 1} account`,
        });
        const amtIn = el('input', {
          type: 'text',
          class: 'ob-input mono text-right',
          placeholder: idx === 0 ? '-42.50' : '(auto)',
          value: p.amount,
          'aria-label': `Posting ${idx + 1} amount`,
        });
        const ccyIn = el('input', {
          type: 'text',
          class: 'ob-input mono',
          value: p.commodity,
          'aria-label': `Posting ${idx + 1} commodity`,
        });
        acctIn.addEventListener('input', () => {
          p.account = acctIn.value;
          invalidatePreview();
          updateBalanceUi();
        });
        amtIn.addEventListener('input', () => {
          p.amount = amtIn.value;
          invalidatePreview();
          updateBalanceUi();
        });
        ccyIn.addEventListener('input', () => {
          p.commodity = ccyIn.value;
          invalidatePreview();
          updateBalanceUi();
        });
        const rmBtn = el('button', {
          type: 'button',
          class: 'ob-icon-btn',
          'aria-label': `Remove posting ${idx + 1}`,
          disabled: draft.postings.length <= 2,
          onClick: () => {
            draft.postings.splice(idx, 1);
            invalidatePreview();
            renderPostings();
            updateBalanceUi();
          },
        }, icon('close', 13));
        return el('div', { class: 'ob-posting-row' }, acctIn, amtIn, ccyIn, rmBtn);
      }),
    );
  }

  payeeInput.addEventListener('change', () => {
    const suggested = learned[payeeInput.value.trim()];
    if (suggested && draft.postings[1] && !draft.postings[1].account) {
      invalidatePreview();
      draft.postings[1].account = suggested;
      renderPostings();
      updateBalanceUi();
    }
  });

  async function previewQuickAdd() {
    invalidatePreview();
    const version = previewVersion;
    diffHost.replaceChildren(el('div', { class: 'text-muted', text: 'Generating diff preview...' }));
    const tags = tagsInput.value
      .split(/[,\s]+/)
      .map((s) => s.replace(/^#/, '').trim())
      .filter(Boolean);
    const postings = draft.postings
      .filter((p) => p.account.trim())
      .map((p) => {
        const obj = { account: p.account.trim() };
        if (p.amount && p.amount.trim()) {
          obj.amount = p.amount.trim();
          obj.commodity = (p.commodity || ccy).trim();
        }
        return obj;
      });
    try {
      const prev = await apiJson('api/quick-add/preview', {
        method: 'POST',
        body: {
          target_file: fileSelect.value || undefined,
          draft: {
            date: dateInput.value,
            flag: flagSelect.value,
            payee: payeeInput.value.trim() || undefined,
            narration: narrInput.value.trim(),
            tags,
            postings,
          },
        },
      });
      if (version !== previewVersion || !dlg.open) return;
      previewObj = prev;
      saveBtn.disabled = false;
      diffHost.replaceChildren(
        el('div', { class: 'ob-card-sub mono', text: `Target: ${prev.target_file} · SHA ${String(prev.expected_sha256 || '').slice(0, 12)}` }),
        formatUnifiedDiff(prev.unified_diff),
      );
    } catch (err) {
      if (version !== previewVersion || !dlg.open) return;
      diffHost.replaceChildren(el('div', { class: 'ob-banner ob-banner--error', text: err.message || 'Preview failed' }));
    }
  }

  saveBtn.addEventListener('click', async () => {
    if (!previewObj) return;
    saveBtn.disabled = true;
    try {
      const res = await apiJson('api/quick-add/commit', {
        method: 'POST',
        body: { preview_id: previewObj.preview_id },
      });
      dlg.close();
      if (res.reloaded === false) {
        toast('Transaction written to file, but reload did not finish yet. Refresh to verify.', 'error');
      } else {
        toast(`Saved transaction to ${res.target_file}.`, 'success');
      }
      state.quickAddMeta = null;
      await loadHealth();
      refreshWorkspace();
    } catch (err) {
      diffHost.replaceChildren(el('div', { class: 'ob-banner ob-banner--error', text: err.message || 'Save failed (file may have changed on disk; preview again).' }));
      previewObj = null;
    }
  });

  renderPostings();
  updateBalanceUi();

  root.replaceChildren(
    payeesList,
    acctsList,
    el('div', { class: 'ob-modal-head' },
      el('h1', { id: 'quick-add-title', class: 'ob-modal-title', text: 'Quick-Add Transaction' }),
      el('button', { type: 'button', class: 'ob-icon-btn', 'aria-label': 'Close', onClick: () => dlg.close() }, icon('close', 14)),
    ),
    el('div', { class: 'ob-modal-body' },
      el('div', { class: 'ob-form-grid' },
        el('div', { class: 'ob-field' }, el('label', { class: 'ob-field-label', text: 'Date' }), dateInput),
        el('div', { class: 'ob-field' }, el('label', { class: 'ob-field-label', text: 'Flag' }), flagSelect),
        el('div', { class: 'ob-field' }, el('label', { class: 'ob-field-label', text: 'Target File' }), fileSelect),
      ),
      el('div', { class: 'ob-form-grid' },
        el('div', { class: 'ob-field' }, el('label', { class: 'ob-field-label', text: 'Payee' }), payeeInput),
        el('div', { class: 'ob-field' }, el('label', { class: 'ob-field-label', text: 'Narration' }), narrInput),
        el('div', { class: 'ob-field' }, el('label', { class: 'ob-field-label', text: 'Tags' }), tagsInput),
      ),
      el('div', { class: 'ob-card-head' },
        el('span', { class: 'ob-field-label', text: 'Postings' }),
        el('div', { class: 'ob-toolbar' },
          balancePill,
          el('button', {
            type: 'button',
            class: 'ob-btn ob-btn--sm',
            onClick: () => {
              draft.postings.push({ account: '', amount: '', commodity: ccy });
              invalidatePreview();
              renderPostings();
              updateBalanceUi();
            },
          }, icon('plus', 12), 'Add leg'),
        ),
      ),
      postingsHost,
      diffHost,
    ),
    el('div', { class: 'ob-modal-foot' },
      el('button', { type: 'button', class: 'ob-btn', text: 'Cancel', onClick: () => dlg.close() }),
      el('button', { type: 'button', class: 'ob-btn', text: 'Preview Diff', onClick: previewQuickAdd }),
      saveBtn,
    ),
  );
  dateInput.focus();
}

// ============================================================================
// HEALTH & LIVE REVISION POLLING
// ============================================================================
async function loadHealth() {
  const prevRev = state.health ? state.health.revision : null;
  const h = await apiJson('api/health');
  state.health = h;
  state.readOnly = Boolean(h.read_only);
  if (!prevRev && h.currency) {
    state.currency = h.currency;
  }
  renderRail();
  renderTopbar();
  return prevRev !== null && h.revision !== prevRev;
}

function startRevisionPolling() {
  clearInterval(pollTimer);
  pollTimer = setInterval(async () => {
    if (document.hidden || !state.authenticated) return;
    try {
      const changed = await loadHealth();
      if (changed) {
        state.quickAddMeta = null;
        toast(`Ledger updated (revision #${state.health.revision}).`, 'info');
        refreshWorkspace();
      }
    } catch (err) {
      if (err instanceof ApiError && err.status === 401) {
        showAuthGate('Session expired.');
      }
    }
  }, 4000);
}

// ============================================================================
// KEYBOARD SHORTCUTS & DIALOG WIRING
// ============================================================================
function isTypingTarget(elTarget) {
  if (!elTarget) return false;
  const tag = elTarget.tagName;
  return tag === 'INPUT' || tag === 'TEXTAREA' || tag === 'SELECT' || elTarget.isContentEditable;
}

function wireShortcuts() {
  document.addEventListener('keydown', (e) => {
    if (!state.authenticated) return;
    const mod = e.ctrlKey || e.metaKey;
    const key = e.key.toLowerCase();

    if (mod && key === 'k') {
      e.preventDefault();
      openOmnibox();
      return;
    }
    if (mod && key === 'n') {
      e.preventDefault();
      openQuickAdd();
      return;
    }
    if (mod && key === 'e') {
      e.preventDefault();
      toggleInspector();
      return;
    }
    if (mod && key === 't') {
      e.preventDefault();
      toggleColorScheme();
      return;
    }

    if (isTypingTarget(e.target) || e.altKey || mod) return;

    const openDialog = document.querySelector('dialog[open]');
    if (openDialog) return;

    if (e.key >= '1' && e.key <= '8') {
      const ws = WORKSPACES[Number(e.key) - 1];
      if (ws) {
        e.preventDefault();
        setWorkspace(ws.id);
      }
      return;
    }

    if (e.key === '/') {
      e.preventDefault();
      if (state.workspace !== 'journal') {
        setWorkspace('journal');
        setTimeout(() => {
          const elIn = document.getElementById('journal-search-input');
          if (elIn) elIn.focus();
        }, 50);
      } else {
        const elIn = document.getElementById('journal-search-input');
        if (elIn) elIn.focus();
      }
      return;
    }

    if (state.workspace === 'triage') {
      if (key === 'j' && state.triage.moveSelection) {
        e.preventDefault();
        state.triage.moveSelection(1);
      } else if (key === 'k' && state.triage.moveSelection) {
        e.preventDefault();
        state.triage.moveSelection(-1);
      } else if (key === 'a' && state.triage.approveCurrent) {
        e.preventDefault();
        state.triage.approveCurrent();
      }
    }
  });
}

function wireStaticDialogs() {
  for (const btn of document.querySelectorAll('[data-close-dialog]')) {
    btn.replaceChildren(icon('close', 15));
    btn.addEventListener('click', () => {
      const id = btn.getAttribute('data-close-dialog');
      const dlg = id && document.getElementById(id);
      if (dlg && dlg.open) dlg.close();
    });
  }
  for (const dlg of document.querySelectorAll('dialog')) {
    dlg.addEventListener('close', () => {
      dlg.returnValue = '';
      if (dlg.id === 'lightbox-dialog') revokeLightboxBlob();
    });
  }
  installDialogLightDismissFallback();
}

// ============================================================================
// BOOTSTRAP
// ============================================================================
async function bootstrapAuthenticated() {
  await loadHealth();
  await refreshWorkspace();
  startRevisionPolling();
}

async function init() {
  wireStaticDialogs();
  wireShortcuts();
  initSchemeSync();

  try {
    const auth = await apiJson('api/auth/status');
    state.authRequired = Boolean(auth.auth_required);
    state.authenticated = Boolean(auth.authenticated);
    state.readOnly = Boolean(auth.read_only);

    if (state.authRequired && !state.authenticated) {
      showAuthGate();
      return;
    }
    await bootstrapAuthenticated();
  } catch (err) {
    const ws = document.getElementById('workspace');
    if (ws) {
      ws.replaceChildren(
        el('div', { class: 'ob-banner ob-banner--error', text: `Could not connect to OpenBeans server: ${err.message}` }),
      );
    }
  }
}

init();
