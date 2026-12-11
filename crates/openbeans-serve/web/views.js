// All 8 OpenBeans workspace renderers.
// Strictly uses programmatic DOM creation and exact API contracts.

import {
  el,
  icon,
  apiJson,
  ApiError,
  apiUrl,
  formatDecimal,
  formatMoney,
  formatAmountObj,
  formatBalance,
  formatUnitsMap,
  formatCellValue,
  formatCount,
  formatPct,
  formatLatency,
  signClass,
  debounce,
  copyToClipboard,
  downloadTextFile,
  formatUnifiedDiff,
  tableWrap,
  shortAccount,
  accountRootClass,
} from './dom.js';
import {
  renderNetWorthChart,
  renderCashflowChart,
  renderSankeyChart,
  renderTreemapChart,
  renderAccountSparkline,
  renderPriceHistoryChart,
} from './charts.js';

function loadingCard(msg = 'Loading...') {
  return el('div', { class: 'ob-card' }, el('div', { class: 'ob-empty', text: msg }));
}

function errorBanner(err, onRetry = null) {
  const msg = err && err.message ? err.message : String(err || 'Request failed');
  return el('div', { class: 'ob-banner ob-banner--error', role: 'alert' },
    el('span', { text: msg }),
    onRetry ? el('button', { type: 'button', class: 'ob-btn ob-btn--sm', text: 'Retry', onClick: onRetry }) : null,
  );
}

function monthRange(monthStr) {
  const m = String(monthStr || '').match(/^(\d{4})-(\d{2})/);
  if (!m) return null;
  const y = Number(m[1]);
  const mo = Number(m[2]);
  const lastDay = new Date(Date.UTC(y, mo, 0)).getUTCDate();
  return {
    from: `${m[1]}-${m[2]}-01`,
    to: `${m[1]}-${m[2]}-${String(lastDay).padStart(2, '0')}`,
  };
}

function pageNav({ limit, offset }, total, onPage) {
  if (!offset && total <= limit) return null;
  const pages = Math.max(1, Math.ceil(total / limit));
  return el('div', { class: 'ob-pager' },
    el('span', { class: 'mono', text: `Page ${Math.min(pages, Math.floor(offset / limit) + 1)} of ${pages}` }),
    el('div', { class: 'ob-toolbar' },
      el('button', { type: 'button', class: 'ob-btn ob-btn--sm', text: 'Prev page', disabled: offset === 0, onClick: () => onPage(Math.max(0, offset - limit)) }),
      el('button', { type: 'button', class: 'ob-btn ob-btn--sm', text: 'Next page', disabled: offset + limit >= total, onClick: () => onPage(offset + limit) }),
    ),
  );
}

// ============================================================================
// 1. OVERVIEW WORKSPACE
// ============================================================================
export async function renderOverview(root, ctx, signal) {
  const { from, to } = ctx.dateRange();
  const { mode, currency } = ctx.state;
  const subTab = ctx.state.overviewTab || 'trends';

  root.replaceChildren(loadingCard('Loading overview...'));

  try {
    const data = await apiJson('api/overview', {
      query: { from, to, mode, ccy: currency },
      signal,
    });
    if (signal.aborted) return;

    const ccy = data.currency || currency;
    const kpis = data.kpis || {};
    const isUnits = (data.mode || mode) === 'units';

    const head = el('div', { class: 'ob-page-head' },
      el('div', {},
        el('h1', { class: 'ob-page-title', text: 'Overview' }),
        el('div', { class: 'ob-page-meta mono', text: `${data.date_from || from || 'Start'} to ${data.date_to || to || 'Latest'} · ${ccy} (${data.mode || mode})` }),
      ),
      el('div', { class: 'ob-toolbar' },
        data.elapsed_us != null ? el('span', { class: 'ob-pill mono', text: formatLatency(data.elapsed_us) }) : null,
        kpis.unpriced_commodities > 0
          ? el('span', { class: 'ob-pill ob-pill--amber', text: `${kpis.unpriced_commodities} unpriced commodities` })
          : null,
      ),
    );

    const kpiValue = (scalar, unitsFallback) => {
      if (!isUnits && scalar !== null && scalar !== undefined) {
        return formatMoney(scalar, ccy);
      }
      if (unitsFallback) return formatUnitsMap(unitsFallback);
      return scalar !== null && scalar !== undefined ? formatMoney(scalar, ccy) : '-';
    };

    const nwDeltaStr = kpis.net_worth_delta != null
      ? `${formatMoney(kpis.net_worth_delta, ccy, { signed: true })} vs start`
      : isUnits ? `${formatUnitsMap(kpis.units?.net_worth_delta)} vs start` : 'Period change';
    const srStr = kpis.savings_rate != null
      ? `Savings rate ${formatPct(Number(kpis.savings_rate) * 100)}`
      : 'Savings rate -';

    const kpiGrid = el('section', { class: 'ob-kpi-grid', 'aria-label': 'Key metrics' },
      el('div', { class: 'ob-kpi' },
        el('div', { class: 'ob-kpi-label', text: 'Net Worth' }),
        el('div', { class: 'ob-kpi-value', text: kpiValue(kpis.net_worth, kpis.units?.net_worth) }),
        el('div', { class: `ob-kpi-sub mono ${signClass(kpis.net_worth_delta)}`, text: nwDeltaStr }),
      ),
      el('div', { class: 'ob-kpi' },
        el('div', { class: 'ob-kpi-label', text: 'Income' }),
        el('div', { class: 'ob-kpi-value num-pos', text: kpiValue(kpis.income, kpis.units?.income) }),
        el('div', { class: 'ob-kpi-sub', text: 'Inflows during period' }),
      ),
      el('div', { class: 'ob-kpi' },
        el('div', { class: 'ob-kpi-label', text: 'Expenses' }),
        el('div', { class: 'ob-kpi-value num-neg', text: kpiValue(kpis.expenses, kpis.units?.expenses) }),
        el('div', { class: 'ob-kpi-sub', text: 'Outflows during period' }),
      ),
      el('div', { class: 'ob-kpi' },
        el('div', { class: 'ob-kpi-label', text: 'Net Savings' }),
        el('div', { class: `ob-kpi-value ${signClass(kpis.net_savings)}`, text: kpiValue(kpis.net_savings, kpis.units?.net_savings) }),
        el('div', { class: 'ob-kpi-sub mono', text: srStr }),
      ),
    );

    // Chart switcher card
    const chartBody = el('div', { class: 'ob-chart-stage' });
    const tabs = [
      ['trends', 'Trends'],
      ['sankey', 'Cashflow Sankey'],
      ['treemap', 'Expense Treemap'],
    ];

    const seg = el('div', { class: 'ob-seg', role: 'tablist', 'aria-label': 'Overview charts' },
      tabs.map(([id, label]) =>
        el('button', {
          type: 'button',
          role: 'tab',
          'aria-selected': subTab === id ? 'true' : 'false',
          class: `ob-seg-btn${subTab === id ? ' is-active' : ''}`,
          text: label,
          onClick: () => {
            ctx.state.overviewTab = id;
            ctx.refreshWorkspace();
          },
        }),
      ),
    );

    const chartCard = el('section', { class: 'ob-card' },
      el('div', { class: 'ob-card-head' },
        el('div', {},
          el('h2', { class: 'ob-card-title', text: subTab === 'sankey' ? 'Cashflow Sankey' : subTab === 'treemap' ? 'Expense Treemap' : 'Net Worth & Monthly Cashflow' }),
          el('div', { class: 'ob-card-sub', text: subTab === 'trends' ? 'Click a month to drill into the Journal' : `Market ${ccy} · Click a flow or tile to drill into the Journal` }),
        ),
        seg,
      ),
      chartBody,
    );

    if (subTab === 'trends' && isUnits) {
      chartBody.appendChild(el('div', { class: 'ob-empty', text: 'Choose Market or At Cost to chart amounts in one currency.' }));
    } else if (subTab === 'trends') {
      chartBody.appendChild(
        el('div', { class: 'ob-grid-2' },
          el('div', {},
            el('div', { class: 'ob-card-sub', text: 'Net Worth Trajectory' }),
            renderNetWorthChart(data.net_worth_series, {
              currency: ccy,
              onPointSelect: (p) => {
                const r = monthRange(p.date || p.label);
                if (r) ctx.openJournal({ from: r.from, to: r.to });
              },
            }),
          ),
          el('div', {},
            el('div', { class: 'ob-card-sub', text: 'Monthly Income vs. Expenses' }),
            renderCashflowChart(data.monthly_cashflow, {
              currency: ccy,
              onMonthClick: (month) => {
                const r = monthRange(month);
                if (r) ctx.openJournal({ from: r.from, to: r.to });
              },
            }),
          ),
        ),
      );
    } else if (subTab === 'sankey') {
      chartBody.appendChild(el('div', { class: 'ob-empty', text: 'Loading Sankey...' }));
      apiJson('api/sankey', { query: { from, to, ccy }, signal })
        .then((sankey) => {
          if (signal.aborted) return;
          chartBody.replaceChildren(
            renderSankeyChart(sankey, {
              currency: ccy,
              onAccountClick: (acct) => ctx.openJournal({ account: acct }),
            }),
          );
        })
        .catch((err) => {
          if (!signal.aborted) chartBody.replaceChildren(errorBanner(err));
        });
    } else if (subTab === 'treemap') {
      chartBody.appendChild(el('div', { class: 'ob-empty', text: 'Loading Treemap...' }));
      apiJson('api/treemap', { query: { from, to, ccy }, signal })
        .then((tree) => {
          if (signal.aborted) return;
          chartBody.replaceChildren(
            renderTreemapChart(tree, {
              currency: ccy,
              onAccountClick: (acct) => ctx.openJournal({ account: acct }),
            }),
          );
        })
        .catch((err) => {
          if (!signal.aborted) chartBody.replaceChildren(errorBanner(err));
        });
    }

    // Budget Health + Top Expenses
    const budgets = data.budgets || [];
    const topExpenses = data.top_expenses || [];

    const largestExpense = budgets.length ? 1 : Math.max(1, ...topExpenses.map((row) => Math.abs(Number(row.amount))));
    const budgetCard = el('section', { class: 'ob-card' },
      el('div', { class: 'ob-card-head' },
        el('h2', { class: 'ob-card-title', text: budgets.length > 0 ? 'Budget Health' : 'Top Expenses' }),
        el('span', { class: 'ob-card-sub', text: budgets.length > 0 ? `${budgets.length} budgets` : `${topExpenses.length} categories` }),
      ),
      budgets.length > 0
        ? el('div', { class: 'ob-budget-list' },
            budgets.map((b) => {
              const targetNum = Math.abs(Number(isUnits ? b.target?.number : b.target_value));
              const actualNum = Math.abs(Number(isUnits ? b.actual?.units?.[b.target?.commodity] ?? 0 : b.actual?.value));
              const comparable = targetNum > 0 && Number.isFinite(actualNum) && !(b.unpriced_commodities > 0);
              const ratio = comparable ? (actualNum / targetNum) * 100 : 0;
              const pct = Math.min(100, Math.max(0, ratio));
              const fillCls = ratio > 100 ? 'ob-progress-fill ob-progress-fill--over' : ratio > 85 ? 'ob-progress-fill ob-progress-fill--warn' : 'ob-progress-fill';
              const fill = el('div', { class: fillCls, style: { '--pct': `${pct.toFixed(1)}%` } });
              return el('div', { class: 'ob-budget-row' },
                el('div', { class: 'ob-budget-head' },
                  el('button', {
                    type: 'button',
                    class: 'ob-link-btn mono',
                    text: shortAccount(b.account) || b.account,
                    onClick: () => ctx.openJournal({ account: b.account }),
                  }),
                  el('span', {
                    class: 'mono text-secondary',
                    text: `${formatBalance(b.actual, ccy, mode)} / ${b.target_value != null ? formatMoney(b.target_value, ccy) : formatAmountObj(b.target)}`,
                  }),
                ),
                comparable ? el('div', { class: 'ob-progress-track' }, fill) : null,
              );
            }),
          )
        : topExpenses.length > 0
          ? el('div', { class: 'ob-budget-list' },
              topExpenses.map((e) => {
                const pct = Math.min(100, (Math.abs(Number(e.amount)) / largestExpense) * 100);
                return el('div', { class: 'ob-budget-row' },
                  el('div', { class: 'ob-budget-head' },
                    el('button', {
                      type: 'button',
                      class: 'ob-link-btn mono',
                      text: shortAccount(e.account) || e.account,
                      onClick: () => ctx.openJournal({ account: e.account }),
                    }),
                    el('span', { class: 'mono', text: e.amount != null ? formatMoney(e.amount, ccy) : formatUnitsMap(e.units) }),
                  ),
                  e.amount != null ? el('div', { class: 'ob-progress-track' },
                    el('div', { class: 'ob-progress-fill', style: { '--pct': `${pct.toFixed(1)}%` } }),
                  ) : null,
                );
              }),
            )
          : el('div', { class: 'ob-empty', text: 'No budgets or expenses recorded in this period.' }),
    );

    // Recent Transactions
    const recent = data.recent_txns || [];
    const recentTable = el('table', { class: 'ob-table' },
      el('thead', {},
        el('tr', {},
          el('th', { scope: 'col', text: 'Date' }),
          el('th', { scope: 'col', text: 'Payee / Narration' }),
          el('th', { scope: 'col', class: 'text-right', text: 'Amount' }),
        ),
      ),
      el('tbody', {},
        recent.map((tx) => {
          const title = [tx.payee, tx.narration].filter(Boolean).join(' · ') || '(untitled)';
          const amtText = tx.posting && tx.posting.amount
            ? formatAmountObj(tx.posting.amount)
            : (tx.accounts && tx.accounts.length > 0 ? shortAccount(tx.accounts[0]) : '-');
          return el('tr', {
            class: `is-clickable${ctx.state.selectedTxnId === tx.id ? ' is-selected' : ''}`,
            onClick: () => ctx.inspectTransaction(tx.id),
          },
            el('td', { class: 'ob-date ob-cell-nowrap', text: tx.date }),
            el('td', { class: 'ob-cell-truncate', title, text: title }),
            el('td', { class: 'ob-amount text-right ob-cell-nowrap', text: amtText }),
          );
        }),
      ),
    );

    const recentCard = el('section', { class: 'ob-card' },
      el('div', { class: 'ob-card-head' },
        el('h2', { class: 'ob-card-title', text: 'Recent Transactions' }),
        el('button', {
          type: 'button',
          class: 'ob-btn ob-btn--sm',
          text: 'Open Journal',
          onClick: () => ctx.setWorkspace('journal'),
        }),
      ),
      recent.length > 0
        ? tableWrap(recentTable, 'Recent transactions')
        : el('div', { class: 'ob-empty', text: 'No transactions in this window.' }),
    );

    root.replaceChildren(
      head,
      kpiGrid,
      chartCard,
      el('div', { class: 'ob-grid-2' }, budgetCard, recentCard),
    );
  } catch (err) {
    if (signal.aborted) return;
    root.replaceChildren(errorBanner(err, () => ctx.refreshWorkspace()));
  }
}

// ============================================================================
// 2. JOURNAL WORKSPACE (Standard Register + Account Mini-Dashboard Mode)
// ============================================================================
export async function renderJournal(root, ctx, signal) {
  const jf = ctx.state.journal;
  const globalRange = ctx.dateRange();
  const from = jf.from || globalRange.from;
  const to = jf.to || globalRange.to;
  const ccy = ctx.state.currency;
  const isAccountMode = Boolean(jf.account && !jf.q && !jf.amount && !jf.commodity && !jf.flag);

  const head = el('div', { class: 'ob-page-head' },
    el('div', {},
      el('h1', { class: 'ob-page-title', text: isAccountMode ? jf.account : 'Journal' }),
      el('div', { class: 'ob-page-meta', text: isAccountMode ? 'Account register with running balances and assertions' : 'Bounded paginated double-entry register' }),
    ),
    el('div', { class: 'ob-toolbar' },
      el('button', {
        type: 'button',
        class: 'ob-btn ob-btn--sm',
        onClick: () => ctx.pinCurrentJournalView(),
      }, icon('pin', 14), 'Pin view'),
      (jf.q || jf.account || jf.amount || jf.commodity || jf.flag || jf.from || jf.to)
        ? el('button', {
            type: 'button',
            class: 'ob-btn ob-btn--sm',
            text: 'Clear filters',
            onClick: () => {
              ctx.resetJournalFilters();
              ctx.refreshWorkspace();
            },
          })
        : null,
    ),
  );

  // Filter bar
  const searchInput = el('input', {
    id: 'journal-search-input',
    type: 'search',
    class: 'ob-input',
    placeholder: 'Search FTS5 payees, narrations, #tags (/)...',
    value: jf.q || '',
    'aria-label': 'Search journal',
  });
  const amountInput = el('input', {
    type: 'text',
    class: 'ob-input mono',
    placeholder: 'Amount (e.g. >100, 10..50)',
    value: jf.amount || '',
    'aria-label': 'Filter by exact amount or range',
  });
  const commodityInput = el('input', {
    type: 'text',
    class: 'ob-input mono',
    placeholder: 'Commodity',
    value: jf.commodity || '',
    'aria-label': 'Filter by commodity',
  });
  const flagSelect = el('select', { class: 'ob-select', 'aria-label': 'Filter by flag' },
    el('option', { value: '', text: 'All flags', selected: !jf.flag }),
    el('option', { value: '*', text: '* Cleared', selected: jf.flag === '*' }),
    el('option', { value: '!', text: '! Pending', selected: jf.flag === '!' }),
  );

  const triggerReload = debounce(() => {
    jf.offset = 0;
    jf.accumulatedRows = [];
    loadBody();
  }, 200);

  searchInput.addEventListener('input', () => {
    jf.q = searchInput.value.trim();
    triggerReload();
  });
  amountInput.addEventListener('input', () => {
    jf.amount = amountInput.value.trim();
    triggerReload();
  });
  commodityInput.addEventListener('input', () => {
    jf.commodity = commodityInput.value.trim();
    triggerReload();
  });
  flagSelect.addEventListener('change', () => {
    jf.flag = flagSelect.value;
    jf.offset = 0;
    jf.accumulatedRows = [];
    loadBody();
  });

  const filterCard = el('div', { class: 'ob-card' },
    el('div', { class: 'ob-toolbar' },
      searchInput,
      amountInput,
      commodityInput,
      flagSelect,
      jf.account
        ? el('span', { class: 'ob-pill ob-pill--accent mono' },
            jf.account,
            el('button', {
              type: 'button',
              class: 'ob-saved-del',
              'aria-label': 'Clear account filter',
              onClick: () => {
                jf.account = '';
                jf.offset = 0;
                jf.accumulatedRows = [];
                ctx.refreshWorkspace();
              },
            }, icon('close', 12)),
          )
        : null,
      (jf.from || jf.to)
        ? el('span', { class: 'ob-pill mono' },
            `${jf.from || '...'} to ${jf.to || '...'}`,
            el('button', {
              type: 'button',
              class: 'ob-saved-del',
              'aria-label': 'Clear custom date range',
              onClick: () => {
                jf.from = '';
                jf.to = '';
                jf.offset = 0;
                jf.accumulatedRows = [];
                ctx.refreshWorkspace();
              },
            }, icon('close', 12)),
          )
        : null,
    ),
  );

  const bodyHost = el('div', { class: 'ob-journal-body' }, loadingCard('Loading journal...'));
  root.replaceChildren(head, filterCard, bodyHost);

  let localAbort = null;
  async function loadBody(append = false) {
    if (localAbort) localAbort.abort();
    localAbort = new AbortController();
    const sig = AbortSignal.any([signal, localAbort.signal]);

    const useAccountEndpoint = Boolean(jf.account && !jf.q && !jf.amount && !jf.commodity && !jf.flag);
    const limit = jf.limit || 100;
    const offset = jf.offset || 0;

    if (!append) bodyHost.replaceChildren(loadingCard('Loading entries...'));

    function present(res, page, render) {
      const rows = append ? [...jf.accumulatedRows.slice(-2 * res.limit), ...page] : page;
      jf.accumulatedRows = rows;
      render(bodyHost, res, rows, ctx, {
        onLoadMore: () => {
          jf.offset = res.offset + page.length;
          loadBody(true);
        },
        onPage: (newOffset) => {
          jf.offset = newOffset;
          loadBody(false);
        },
      });
    }

    try {
      if (useAccountEndpoint) {
        const res = await apiJson('api/journal/account', {
          query: { account: jf.account, from, to, ccy, limit, offset },
          signal: sig,
        });
        if (sig.aborted) return;
        present(res, res.items, renderAccountJournalBody);
      } else {
        const res = await apiJson('api/journal', {
          query: {
            from,
            to,
            q: jf.q,
            account: jf.account,
            commodity: jf.commodity,
            flag: jf.flag,
            amount: jf.amount,
            limit,
            offset,
          },
          signal: sig,
        });
        if (sig.aborted) return;
        present(res, res.rows, renderStandardJournalBody);
      }
    } catch (err) {
      if (!sig.aborted) bodyHost.replaceChildren(errorBanner(err, () => loadBody(false)));
    }
  }

  await loadBody(false);
}

function journalAccountLinks(accounts, ctx) {
  return accounts.map((account, index) => [
    index > 0 ? ', ' : '',
    el('button', {
      type: 'button',
      class: 'ob-account-link mono',
      text: shortAccount(account),
      title: account,
      'aria-label': `Open account ${account}`,
      onClick: (e) => {
        e.stopPropagation();
        ctx.openJournal({ account });
      },
    }),
  ]);
}

function renderStandardJournalBody(host, res, rows, ctx, { onLoadMore, onPage }) {
  const total = res.total_count ?? rows.length;
  const limit = res.limit || 100;
  const next = res.offset + res.rows.length;
  const first = next - rows.length;

  const tbody = el('tbody', {},
    rows.map((tx) => {
      const flag = tx.flag || '*';
      const flagCls = flag === '!' ? 'ob-flag ob-flag--pending' : 'ob-flag ob-flag--cleared';
      const accts = (tx.accounts || []).slice(0, 3);
      const amtText = tx.posting && tx.posting.amount
        ? formatAmountObj(tx.posting.amount)
        : '';

      return el('tr', {
        class: `is-clickable${ctx.state.selectedTxnId === tx.id ? ' is-selected' : ''}`,
        onClick: () => ctx.inspectTransaction(tx.id),
      },
        el('td', { class: 'ob-date ob-cell-nowrap', text: tx.date }),
        el('td', { class: 'ob-cell-nowrap' }, el('span', { class: flagCls, text: flag })),
        el('td', {},
          el('div', {},
            tx.payee ? el('strong', { text: tx.payee }) : null,
            tx.payee && tx.narration ? ' · ' : '',
            el('span', { class: 'text-secondary', text: tx.narration || (!tx.payee ? '(no narration)' : '') }),
          ),
          (tx.tags && tx.tags.length > 0)
            ? el('div', { class: 'ob-toolbar' },
                tx.tags.map((t) => el('button', {
                  type: 'button',
                  class: 'ob-tag',
                  text: `#${t}`,
                  onClick: (e) => {
                    e.stopPropagation();
                    ctx.openJournal({ q: `#${t}` });
                  },
                })),
              )
            : null,
        ),
        el('td', {},
          journalAccountLinks(accts, ctx),
          (tx.accounts && tx.accounts.length > 3)
            ? el('span', { class: 'text-muted mono', text: ` +${tx.accounts.length - 3}` })
            : null,
        ),
        el('td', { class: 'ob-amount text-right ob-cell-nowrap', text: amtText || '-' }),
      );
    }),
  );

  const table = el('table', { class: 'ob-table' },
    el('thead', {},
      el('tr', {},
        el('th', { scope: 'col', text: 'Date' }),
        el('th', { scope: 'col', text: 'F' }),
        el('th', { scope: 'col', text: 'Payee & Narration' }),
        el('th', { scope: 'col', text: 'Accounts' }),
        el('th', { scope: 'col', class: 'text-right', text: 'Amount' }),
      ),
    ),
    tbody,
  );

  const hasMore = next < total;
  const pager = el('div', { class: 'ob-pager' },
    el('span', { class: 'mono', text: `Showing ${rows.length ? `${formatCount(first + 1)} to ${formatCount(next)}` : '0'} of ${formatCount(total)} transactions · ${formatLatency(res.elapsed_us)}` }),
    el('div', { class: 'ob-toolbar' },
      first > 0
        ? el('button', { type: 'button', class: 'ob-btn ob-btn--sm', text: 'Prev page', onClick: () => onPage(Math.max(0, first - limit)) })
        : null,
      hasMore
        ? el('button', { type: 'button', class: 'ob-btn ob-btn--sm ob-btn--primary', text: `Load more (${Math.min(limit, total - next)})`, onClick: onLoadMore })
        : null,
      hasMore
        ? el('button', { type: 'button', class: 'ob-btn ob-btn--sm', text: 'Next page', onClick: () => onPage(next) })
        : null,
    ),
  );

  host.replaceChildren(
    rows.length > 0
      ? el('div', { class: 'ob-card' }, tableWrap(table, 'Journal register'), pager)
      : el('div', { class: 'ob-card' }, el('div', { class: 'ob-empty', text: 'No matching transactions.' }), pager),
  );
}

function renderAccountJournalBody(host, res, items, ctx, { onLoadMore, onPage }) {
  const ccy = res.currency || ctx.state.currency;
  const mode = ctx.state.mode === 'units' ? 'units' : 'market';
  const sum = res.summary || {};
  const total = res.total_items ?? items.length;
  const limit = res.limit || 200;
  const next = res.offset + res.items.length;
  const first = next - items.length;
  const descendantPrefix = `${res.account}:`;

  const miniDash = el('section', { class: 'ob-card' },
    el('div', { class: 'ob-kpi-grid' },
      el('div', { class: 'ob-kpi' },
        el('div', { class: 'ob-kpi-label', text: 'Opening Balance' }),
        el('div', { class: 'ob-kpi-value', text: formatBalance(sum.opening_balance, ccy, mode) }),
      ),
      el('div', { class: 'ob-kpi' },
        el('div', { class: 'ob-kpi-label', text: 'Closing Balance' }),
        el('div', { class: 'ob-kpi-value', text: formatBalance(sum.closing_balance, ccy, mode) }),
      ),
      el('div', { class: 'ob-kpi' },
        el('div', { class: 'ob-kpi-label', text: 'Net Change' }),
        el('div', { class: `ob-kpi-value ${signClass(sum.value_delta)}`, text: sum.value_delta != null ? formatMoney(sum.value_delta, ccy, { signed: true }) : formatBalance(sum.net_change, ccy, mode) }),
      ),
      el('div', { class: 'ob-kpi' },
        el('div', { class: 'ob-kpi-label', text: 'Balance Trend' }),
        renderAccountSparkline(sum.sparkline, { currency: ccy }),
      ),
    ),
  );

  const tbody = el('tbody', {},
    items.map((item) => {
      if (item.kind === 'balance') {
        const status = item.status || (item.passed ? 'PASS' : 'FAIL');
        const pillCls = status === 'PASS' ? 'ob-pill ob-pill--green' : status === 'FAIL' ? 'ob-pill ob-pill--red' : 'ob-pill ob-pill--amber';
        const rowCls = status === 'PASS' ? 'is-balance-pass' : status === 'FAIL' ? 'is-balance-fail' : '';
        return el('tr', { class: rowCls },
          el('td', { class: 'ob-date ob-cell-nowrap', text: item.date }),
          el('td', {}, el('span', { class: pillCls, text: status })),
          el('td', {},
            el('strong', { text: 'Balance Assertion' }),
            ' · Expected ',
            el('span', { class: 'mono', text: formatAmountObj(item.expected) }),
            item.actual != null ? [' · Actual ', el('span', { class: 'mono', text: formatAmountObj(item.actual) })] : null,
          ),
          el('td', {}),
          el('td', { class: 'ob-amount text-right ob-cell-nowrap', text: item.delta != null ? formatAmountObj(item.delta, { signed: true }) : '0' }),
          el('td', { class: 'ob-amount text-right ob-cell-nowrap', text: formatAmountObj(item.actual ?? item.expected) }),
        );
      }

      const tx = item.transaction || {};
      const flag = tx.flag || '*';
      const flagCls = flag === '!' ? 'ob-flag ob-flag--pending' : 'ob-flag ob-flag--cleared';
      const title = [tx.payee, tx.narration].filter(Boolean).join(' · ') || '(untitled)';
      const accounts = tx.accounts || [];
      const counterAccounts = accounts.filter((account) => account !== res.account && !account.startsWith(descendantPrefix));
      return el('tr', {
        class: `is-clickable${ctx.state.selectedTxnId === tx.id ? ' is-selected' : ''}`,
        onClick: () => tx.id && ctx.inspectTransaction(tx.id),
      },
        el('td', { class: 'ob-date ob-cell-nowrap', text: tx.date }),
        el('td', {}, el('span', { class: flagCls, text: flag })),
        el('td', { class: 'ob-cell-truncate', title, text: title }),
        el('td', {}, journalAccountLinks(counterAccounts.length ? counterAccounts : accounts, ctx)),
        el('td', { class: `ob-amount text-right ob-cell-nowrap`, text: formatBalance(item.delta, ccy, mode, { signed: true }) }),
        el('td', { class: 'ob-amount text-right ob-cell-nowrap', text: formatBalance(item.running_balance, ccy, mode) }),
      );
    }),
  );

  const table = el('table', { class: 'ob-table' },
    el('thead', {},
      el('tr', {},
        el('th', { scope: 'col', text: 'Date' }),
        el('th', { scope: 'col', text: 'Status' }),
        el('th', { scope: 'col', text: 'Entry' }),
        el('th', { scope: 'col', text: 'Counter Accounts' }),
        el('th', { scope: 'col', class: 'text-right', text: 'Change' }),
        el('th', { scope: 'col', class: 'text-right', text: 'Running Balance' }),
      ),
    ),
    tbody,
  );

  const hasMore = next < total;
  const pager = el('div', { class: 'ob-pager' },
    el('span', { class: 'mono', text: `Showing ${items.length ? `${formatCount(first + 1)} to ${formatCount(next)}` : '0'} of ${formatCount(total)} items · ${formatLatency(res.elapsed_us)} · ${mode === 'units' ? 'Units' : `Market ${ccy}`}` }),
    el('div', { class: 'ob-toolbar' },
      first > 0
        ? el('button', { type: 'button', class: 'ob-btn ob-btn--sm', text: 'Prev page', onClick: () => onPage(Math.max(0, first - limit)) })
        : null,
      hasMore
        ? el('button', { type: 'button', class: 'ob-btn ob-btn--sm ob-btn--primary', text: 'Load more', onClick: onLoadMore })
        : null,
    ),
  );

  host.replaceChildren(
    miniDash,
    el('div', { class: 'ob-card' },
      items.length > 0 ? tableWrap(table, `Account register for ${res.account}`) : el('div', { class: 'ob-empty', text: 'No entries in this period.' }),
      pager,
    ),
  );
}

// ============================================================================
// 3. ACCOUNTS WORKSPACE (Single Period Hierarchy + 4-Year Multi-Year Matrix)
// ============================================================================
export async function renderAccounts(root, ctx, signal) {
  const ac = ctx.state.accounts;
  const { from, to } = ctx.dateRange();
  const { mode, currency } = ctx.state;

  const head = el('div', { class: 'ob-page-head' },
    el('div', {},
      el('h1', { class: 'ob-page-title', text: 'Accounts' }),
      el('div', { class: 'ob-page-meta', text: 'Financial statements, hierarchical balances, and 4-year comparison' }),
    ),
    el('div', { class: 'ob-toolbar' },
      el('div', { class: 'ob-seg', role: 'tablist', 'aria-label': 'Statement type' },
        [
          ['bs', 'Balance Sheet'],
          ['is', 'Income Statement'],
          ['tb', 'Trial Balance'],
        ].map(([id, label]) =>
          el('button', {
            type: 'button',
            role: 'tab',
            'aria-selected': ac.tab === id ? 'true' : 'false',
            class: `ob-seg-btn${ac.tab === id ? ' is-active' : ''}`,
            text: label,
            onClick: () => {
              ac.tab = id;
              ac.offset = 0;
              if (id === 'tb' && ac.multiyear) ac.multiyear = false;
              ctx.refreshWorkspace();
            },
          }),
        ),
      ),
      ac.tab !== 'tb'
        ? el('div', { class: 'ob-seg', role: 'group', 'aria-label': 'Comparison mode' },
            el('button', {
              type: 'button',
              class: `ob-seg-btn${!ac.multiyear ? ' is-active' : ''}`,
              text: 'Single Period',
              onClick: () => {
                ac.multiyear = false;
                ac.offset = 0;
                ctx.refreshWorkspace();
              },
            }),
            el('button', {
              type: 'button',
              class: `ob-seg-btn${ac.multiyear ? ' is-active' : ''}`,
              text: 'Multi-Year',
              onClick: () => {
                ac.multiyear = true;
                ac.offset = 0;
                ctx.refreshWorkspace();
              },
            }),
          )
        : null,
      !ac.multiyear
        ? el('label', { class: 'ob-btn ob-btn--sm' },
            el('input', {
              type: 'checkbox',
              checked: ac.hideInactive,
              onChange: (e) => {
                ac.hideInactive = e.target.checked;
                ac.offset = 0;
                ctx.refreshWorkspace();
              },
            }),
            'Hide inactive',
          )
        : null,
    ),
  );

  const stage = el('div', {}, loadingCard('Loading accounts...'));
  root.replaceChildren(head, stage);

  try {
    if (ac.multiyear && ac.tab !== 'tb') {
      const data = await apiJson('api/accounts/multiyear', {
        query: { tab: ac.tab, mode, ccy: currency, limit: 200, offset: ac.offset },
        signal,
      });
      if (signal.aborted) return;
      renderMultiYearView(stage, data, ctx);
    } else {
      const data = await apiJson('api/accounts', {
        query: {
          tab: ac.tab,
          from,
          to,
          mode,
          ccy: currency,
          hide_inactive: ac.hideInactive ? 'true' : 'false',
          limit: 200,
          offset: ac.offset,
        },
        signal,
      });
      if (signal.aborted) return;
      renderSinglePeriodAccounts(stage, data, ctx);
    }
  } catch (err) {
    if (!signal.aborted) stage.replaceChildren(errorBanner(err, () => ctx.refreshWorkspace()));
  }
}

function renderSinglePeriodAccounts(stage, data, ctx) {
  const ccy = ctx.state.currency;
  const mode = ctx.state.mode;
  const collapsed = ctx.state.accounts.collapsed;
  const rows = [];

  function walk(nodes, depth) {
    for (const n of nodes || []) {
      const hasChildren = Array.isArray(n.children) && n.children.length > 0;
      const isCollapsed = collapsed.has(n.account);
      rows.push({ node: n, depth, hasChildren, isCollapsed });
      if (hasChildren && !isCollapsed) {
        walk(n.children, depth + 1);
      }
    }
  }
  walk(data.roots, 0);

  const tbody = el('tbody', {},
    rows.map(({ node, depth, hasChildren, isCollapsed }) => {
      const label = depth === 0 ? node.account : node.account.split(':').pop();
      const unpriced = node.total?.unpriced_commodities > 0;
      return el('tr', {},
        el('th', { scope: 'row' },
          el('div', { class: 'ob-tree-cell', style: { '--depth': depth } },
            hasChildren
              ? el('button', {
                  type: 'button',
                  class: 'ob-tree-toggle',
                  'aria-expanded': isCollapsed ? 'false' : 'true',
                  'aria-label': `${isCollapsed ? 'Expand' : 'Collapse'} ${node.account}`,
                  onClick: () => {
                    if (isCollapsed) collapsed.delete(node.account);
                    else collapsed.add(node.account);
                    renderSinglePeriodAccounts(stage, data, ctx);
                  },
                }, icon(isCollapsed ? 'chevronRight' : 'chevronDown', 13))
              : el('span', { class: 'ob-tree-toggle', 'aria-hidden': 'true' }),
            el('button', {
              type: 'button',
              class: `ob-link-btn mono ${accountRootClass(node.account)}`,
              text: label,
              title: node.account,
              onClick: () => ctx.openJournal({ account: node.account }),
            }),
            unpriced ? el('span', { class: 'ob-pill ob-pill--amber', text: 'unpriced' }) : null,
            node.closed ? el('span', { class: 'ob-pill', text: 'closed' }) : null,
          ),
        ),
        el('td', { class: 'ob-amount text-right ob-cell-nowrap', text: formatBalance(node.direct, ccy, mode) }),
        el('td', { class: 'ob-amount text-right ob-cell-nowrap', text: formatBalance(node.total, ccy, mode) }),
        el('td', { class: 'ob-amount text-right ob-cell-nowrap text-secondary', text: formatBalance(node.prior_total, ccy, mode) }),
        el('td', { class: `ob-amount text-right ob-cell-nowrap ${signClass(node.delta)}`, text: node.delta != null ? formatMoney(node.delta, ccy, { signed: true }) : '-' }),
      );
    }),
  );

  const table = el('table', { class: 'ob-table' },
    el('thead', {},
      el('tr', {},
        el('th', { scope: 'col', text: 'Account' }),
        el('th', { scope: 'col', class: 'text-right', text: 'Direct' }),
        el('th', { scope: 'col', class: 'text-right', text: 'Total' }),
        el('th', { scope: 'col', class: 'text-right', text: 'Prior Period' }),
        el('th', { scope: 'col', class: 'text-right', text: 'Delta' }),
      ),
    ),
    tbody,
  );

  stage.replaceChildren(
    el('div', { class: 'ob-card' },
      rows.length > 0 ? tableWrap(table, 'Accounts hierarchy') : el('div', { class: 'ob-empty', text: 'No accounts in this statement.' }),
      el('div', { class: 'ob-pager' },
        el('span', { class: 'mono', text: `${formatCount(rows.length)} visible accounts · ${formatLatency(data.elapsed_us)}` }),
      ),
      pageNav(data, data.total_nodes, (offset) => {
        ctx.state.accounts.offset = offset;
        ctx.refreshWorkspace();
      }),
    ),
  );
}

function renderMultiYearView(stage, data, ctx) {
  const years = data.years || [];
  const rows = data.rows || [];
  const ccy = ctx.state.currency;
  const mode = ctx.state.mode;

  if (!ctx.state.accounts.selectedMultiRow && rows.length > 0) {
    const withDrivers = rows.find((r) => r.top_driver_payees && r.top_driver_payees.length > 0);
    ctx.state.accounts.selectedMultiRow = (withDrivers || rows[0]).account;
  }

  const selectedRow = rows.find((r) => r.account === ctx.state.accounts.selectedMultiRow) || rows[0];

  const tbody = el('tbody', {},
    rows.map((r) => {
      const isSelected = selectedRow && selectedRow.account === r.account;
      return el('tr', {
        class: `is-clickable${isSelected ? ' is-selected' : ''}`,
        onClick: () => {
          ctx.state.accounts.selectedMultiRow = r.account;
          renderMultiYearView(stage, data, ctx);
        },
      },
        el('th', { scope: 'row' },
          el('div', { class: 'ob-tree-cell', style: { '--depth': r.depth || 0 } },
            el('button', {
              type: 'button',
              class: `ob-link-btn mono ${accountRootClass(r.account)}`,
              text: (r.depth || 0) === 0 ? r.account : r.account.split(':').pop(),
              title: r.account,
              onClick: (e) => {
                e.stopPropagation();
                ctx.openJournal({ account: r.account });
              },
            }),
          ),
        ),
        years.map((yr, idx) => {
          const val = r.values_by_year && r.values_by_year[idx];
          const units = r.units_by_year && r.units_by_year[idx];
          const txt = mode === 'units'
            ? formatUnitsMap(units)
            : (val != null ? formatDecimal(val) : formatUnitsMap(units));
          return el('td', { class: 'ob-amount text-right ob-cell-nowrap', text: txt || '-' });
        }),
        el('td', {
          class: `ob-amount text-right ob-cell-nowrap ${signClass(r.latest_delta)}`,
          text: r.latest_delta != null ? formatDecimal(r.latest_delta, { signed: true }) : '-',
        }),
      );
    }),
  );

  const table = el('table', { class: 'ob-table' },
    el('thead', {},
      el('tr', {},
        el('th', { scope: 'col', text: 'Account' }),
        years.map((y) => el('th', { scope: 'col', class: 'text-right', text: String(y) })),
        el('th', { scope: 'col', class: 'text-right', text: 'YoY Delta' }),
      ),
    ),
    tbody,
  );

  const drivers = (selectedRow && selectedRow.top_driver_payees) || [];
  const driverPanel = el('aside', { class: 'ob-card' },
    el('div', { class: 'ob-card-head' },
      el('h2', { class: 'ob-card-title', text: 'Top Driver Payees' }),
      selectedRow ? el('span', { class: 'ob-card-sub mono', text: shortAccount(selectedRow.account) || selectedRow.account }) : null,
    ),
    drivers.length > 0
      ? el('div', { class: 'ob-budget-list' },
          drivers.map(([payee, amt]) =>
            el('div', { class: 'ob-budget-head' },
              el('button', {
                type: 'button',
                class: 'ob-link-btn',
                text: payee || '(no payee)',
                onClick: () => ctx.openJournal({ q: payee, account: selectedRow ? selectedRow.account : '' }),
              }),
              el('span', { class: 'mono', text: formatMoney(amt, ccy) }),
            ),
          ),
        )
      : el('div', { class: 'ob-empty', text: 'Select an account row to inspect top payees.' }),
  );

  stage.replaceChildren(
    el('div', { class: 'ob-grid-split' },
      el('div', { class: 'ob-card' },
        rows.length > 0 ? tableWrap(table, 'Multi-year accounts matrix') : el('div', { class: 'ob-empty', text: 'No multi-year data.' }),
        el('div', { class: 'ob-pager' },
          el('span', { class: 'mono', text: `${formatCount(rows.length)} rows · ${ccy} · ${formatLatency(data.elapsed_us)}` }),
        ),
        pageNav(data, data.total_rows, (offset) => {
          ctx.state.accounts.offset = offset;
          ctx.state.accounts.selectedMultiRow = null;
          ctx.refreshWorkspace();
        }),
      ),
      driverPanel,
    ),
  );
}

// ============================================================================
// 4. HOLDINGS WORKSPACE
// ============================================================================
export async function renderHoldings(root, ctx, signal) {
  const { from, to } = ctx.dateRange();
  const { mode, currency } = ctx.state;
  const h = ctx.state.holdings;

  root.replaceChildren(loadingCard('Loading holdings...'));

  try {
    const data = await apiJson('api/holdings', {
      query: {
        as_of: to,
        from,
        mode,
        ccy: currency,
        commodity: h.commodity || '',
        limit: 150,
        offset: h.offset || 0,
      },
      signal,
    });
    if (signal.aborted) return;

    const ccy = data.currency || currency;
    const totals = data.totals || {};
    const cov = data.coverage || {};
    const commodities = data.commodities || [];
    const activeCommodity = data.commodity || h.commodity || commodities[0] || '';

    const head = el('div', { class: 'ob-page-head' },
      el('div', {},
        el('h1', { class: 'ob-page-title', text: 'Holdings & Lots' }),
        el('div', { class: 'ob-page-meta mono', text: `As of ${data.as_of || to || 'Latest'} · ${ccy} (${data.mode || mode})` }),
      ),
      el('div', { class: 'ob-toolbar' },
        cov.unpriced_lots > 0
          ? el('span', { class: 'ob-pill ob-pill--amber' }, icon('warning', 13), `${cov.unpriced_lots} missing price`)
          : el('span', { class: 'ob-pill ob-pill--green' }, icon('check', 13), `${cov.priced_lots ?? 0} priced lots`),
        el('span', { class: 'ob-pill mono', text: formatLatency(data.elapsed_us) }),
      ),
    );

    const valuationLabel = mode === 'cost' ? 'Cost Value' : mode === 'units' ? 'Position Units' : 'Market Value';
    const kpis = el('section', { class: 'ob-kpi-grid' },
      el('div', { class: 'ob-kpi' },
        el('div', { class: 'ob-kpi-label', text: valuationLabel }),
        el('div', { class: 'ob-kpi-value', text: mode === 'units' ? formatUnitsMap(totals.units) : formatMoney(totals.value, ccy) }),
      ),
      el('div', { class: 'ob-kpi' },
        el('div', { class: 'ob-kpi-label', text: 'Cost Basis' }),
        el('div', { class: 'ob-kpi-value', text: formatMoney(totals.cost_value, ccy) }),
      ),
      el('div', { class: 'ob-kpi' },
        el('div', { class: 'ob-kpi-label', text: 'Unrealized Gain' }),
        el('div', { class: `ob-kpi-value ${signClass(totals.unrealized_gain)}`, text: formatMoney(totals.unrealized_gain, ccy, { signed: true }) }),
      ),
      el('div', { class: 'ob-kpi' },
        el('div', { class: 'ob-kpi-label', text: 'Lots Coverage' }),
        el('div', { class: 'ob-kpi-value', text: formatCount(data.total_lots ?? (data.lots || []).length) }),
        el('div', { class: 'ob-kpi-sub mono', text: `${cov.priced_lots ?? 0} priced · ${cov.costed_lots ?? 0} costed` }),
      ),
    );

    // Commodity selector + Price History Chart
    const commPills = el('div', { class: 'ob-toolbar' },
      el('button', {
        type: 'button',
        class: `ob-btn ob-btn--sm${!h.commodity ? ' ob-btn--primary' : ''}`,
        text: 'All',
        onClick: () => {
          h.commodity = '';
          h.offset = 0;
          ctx.refreshWorkspace();
        },
      }),
      commodities.slice(0, 14).map((sym) =>
        el('button', {
          type: 'button',
          class: `ob-btn ob-btn--sm mono${h.commodity === sym ? ' ob-btn--primary' : ''}`,
          text: sym,
          onClick: () => {
            h.commodity = sym;
            h.offset = 0;
            ctx.refreshWorkspace();
          },
        }),
      ),
    );

    const priceCard = el('section', { class: 'ob-card' },
      el('div', { class: 'ob-card-head' },
        el('h2', { class: 'ob-card-title', text: activeCommodity ? `Price History: ${activeCommodity}` : 'Price History' }),
        commPills,
      ),
      renderPriceHistoryChart(data.price_history, { commodity: activeCommodity, currency: ccy }),
    );

    // Lots table
    const lots = data.lots || [];
    const table = el('table', { class: 'ob-table' },
      el('thead', {},
        el('tr', {},
          el('th', { scope: 'col', text: 'Account' }),
          el('th', { scope: 'col', text: 'Commodity' }),
          el('th', { scope: 'col', class: 'text-right', text: 'Units' }),
          el('th', { scope: 'col', class: 'text-right', text: 'Cost / Unit' }),
          el('th', { scope: 'col', text: 'Acq Date' }),
          el('th', { scope: 'col', class: 'text-right', text: 'Price' }),
          el('th', { scope: 'col', class: 'text-right', text: valuationLabel }),
          el('th', { scope: 'col', class: 'text-right', text: 'Gain' }),
        ),
      ),
      el('tbody', {},
        lots.map((lot) =>
          el('tr', {},
            el('th', { scope: 'row' },
              el('button', {
                type: 'button',
                class: 'ob-link-btn mono',
                text: shortAccount(lot.account) || lot.account,
                title: lot.account,
                onClick: () => ctx.openJournal({ account: lot.account }),
              }),
            ),
            el('td', { class: 'mono ob-cell-nowrap' },
              el('button', {
                type: 'button',
                class: 'ob-link-btn mono',
                text: lot.commodity,
                onClick: () => {
                  h.commodity = lot.commodity;
                  h.offset = 0;
                  ctx.refreshWorkspace();
                },
              }),
            ),
            el('td', { class: 'ob-amount text-right ob-cell-nowrap', text: formatDecimal(lot.units, { decimals: null }) }),
            el('td', { class: 'ob-amount text-right ob-cell-nowrap', text: lot.cost_per_unit != null ? formatMoney(lot.cost_per_unit, lot.cost_currency || '') : '-' }),
            el('td', { class: 'ob-date ob-cell-nowrap', text: lot.acq_date || '-' }),
            el('td', { class: 'ob-amount text-right ob-cell-nowrap' },
              lot.price != null
                ? formatMoney(lot.price, ccy)
                : el('span', { class: 'ob-pill ob-pill--amber', text: 'Missing' }),
            ),
            el('td', { class: 'ob-amount text-right ob-cell-nowrap', text: formatMoney(lot.value, mode === 'units' ? lot.commodity : ccy) }),
            el('td', { class: `ob-amount text-right ob-cell-nowrap ${signClass(lot.unrealized_gain)}`, text: formatMoney(lot.unrealized_gain, ccy, { signed: true }) }),
          ),
        ),
      ),
    );

    const lotsCard = el('section', { class: 'ob-card' },
      el('div', { class: 'ob-card-head' },
        el('h2', { class: 'ob-card-title', text: 'Cost Lots' }),
        el('span', { class: 'ob-card-sub mono', text: `${formatCount(lots.length)} of ${formatCount(data.total_lots ?? lots.length)} lots` }),
      ),
      lots.length > 0 ? tableWrap(table, 'Holdings cost lots') : el('div', { class: 'ob-empty', text: 'No holdings lots found.' }),
      pageNav(data, data.total_lots, (offset) => {
        h.offset = offset;
        ctx.refreshWorkspace();
      }),
    );

    root.replaceChildren(head, kpis, priceCard, lotsCard);
  } catch (err) {
    if (!signal.aborted) root.replaceChildren(errorBanner(err, () => ctx.refreshWorkspace()));
  }
}

// ============================================================================
// 5. QUERIES WORKSPACE (BQL Editor + Saved Queries + CSV Export)
// ============================================================================
export async function renderQueries(root, ctx, signal) {
  const qs = ctx.state.queries;

  const head = el('div', { class: 'ob-page-head' },
    el('div', {},
      el('h1', { class: 'ob-page-title', text: 'Queries (BQL)' }),
      el('div', { class: 'ob-page-meta', text: 'Run native Beancount Query Language statements and export CSV' }),
    ),
  );

  const sidebarList = el('div', { class: 'ob-sidebar-list' }, el('div', { class: 'ob-empty', text: 'Loading saved queries...' }));
  const textarea = el('textarea', {
    class: 'ob-textarea mono',
    rows: 5,
    placeholder: 'SELECT date, payee, narration, position WHERE account ~ "Expenses" ORDER BY date DESC LIMIT 50',
    value: qs.sql || 'SELECT account, sum(position) GROUP BY account ORDER BY account LIMIT 50',
    'aria-label': 'BQL query editor',
  });
  const resultHost = el('div', {});

  let runVersion = 0;
  async function runQuery(offset = 0, query = textarea.value.trim()) {
    const version = ++runVersion;
    qs.sql = textarea.value;
    if (!query) return;
    resultHost.replaceChildren(loadingCard('Running BQL query...'));
    try {
      const res = await apiJson('api/queries/run', {
        method: 'POST',
        query: { limit: 200, offset },
        body: { query },
        signal,
      });
      if (signal.aborted || version !== runVersion) return;
      qs.lastQuery = query;
      qs.lastResult = res;
      renderBqlResult(resultHost, res, {
        onPage: (nextOffset) => runQuery(nextOffset, query),
      });
    } catch (err) {
      if (!signal.aborted && version === runVersion) resultHost.replaceChildren(errorBanner(err, () => runQuery(offset, query)));
    }
  }

  async function exportCsv() {
    const { lastResult, lastQuery: query } = qs;
    if (!lastResult || !query) {
      ctx.toast('Run a query before exporting its result page.', 'error');
      return;
    }
    try {
      const url = apiUrl('api/queries/run', { format: 'csv', limit: lastResult.limit, offset: lastResult.offset });
      const resp = await fetch(url, {
        method: 'POST',
        credentials: 'same-origin',
        headers: { 'Content-Type': 'application/json', Accept: 'text/csv' },
        body: JSON.stringify({ query }),
        signal,
      });
      if (!resp.ok) {
        const errText = await resp.text();
        throw new Error(errText || `Export failed (${resp.status})`);
      }
      const csv = await resp.text();
      downloadTextFile('openbeans-query.csv', csv, 'text/csv;charset=utf-8');
      ctx.toast(`Exported ${formatCount(lastResult.rows.length)} rows from the displayed page.`, 'success');
    } catch (err) {
      ctx.toast(err.message || 'CSV export failed', 'error');
    }
  }

  textarea.addEventListener('keydown', (e) => {
    if ((e.ctrlKey || e.metaKey) && e.key === 'Enter') {
      e.preventDefault();
      runQuery(0);
    }
  });

  const editorCard = el('div', { class: 'ob-card' },
    el('div', { class: 'ob-card-head' },
      el('h2', { class: 'ob-card-title', text: 'BQL Editor' }),
      el('div', { class: 'ob-toolbar' },
        el('button', { type: 'button', class: 'ob-btn ob-btn--sm', title: 'Export the displayed result page', onClick: exportCsv }, icon('download', 14), 'Export CSV page'),
        el('button', { type: 'button', class: 'ob-btn ob-btn--sm ob-btn--primary', onClick: () => runQuery(0) }, 'Run Query (Ctrl+Enter)'),
      ),
    ),
    textarea,
  );

  const layout = el('div', { class: 'ob-grid-sidebar' },
    el('aside', { class: 'ob-card' },
      el('div', { class: 'ob-card-head' },
        el('h2', { class: 'ob-card-title', text: 'Saved Queries' }),
      ),
      sidebarList,
    ),
    el('div', { class: 'ob-query-main' }, editorCard, resultHost),
  );

  root.replaceChildren(head, layout);

  if (qs.lastResult) {
    renderBqlResult(resultHost, qs.lastResult, { onPage: (off) => runQuery(off, qs.lastQuery) });
  }

  try {
    const saved = await apiJson('api/queries', { query: { limit: 100, offset: 0 }, signal });
    if (signal.aborted) return;
    const list = saved.queries || [];
    if (list.length === 0) {
      sidebarList.replaceChildren(el('div', { class: 'ob-empty', text: 'No saved query directives in ledger.' }));
    } else {
      sidebarList.replaceChildren(
        ...list.map((q) =>
          el('button', {
            type: 'button',
            class: `ob-sidebar-item${qs.activeName === q.name ? ' is-active' : ''}`,
            onClick: () => {
              qs.activeName = q.name;
              qs.sql = q.query_string;
              textarea.value = q.query_string;
              runQuery(0);
            },
          },
            el('strong', { text: q.name }),
            el('span', { class: 'text-muted mono ob-cell-truncate', text: q.query_string }),
          ),
        ),
      );
    }
    if (qs.autoRun) {
      qs.autoRun = false;
      runQuery(0);
    }
  } catch (err) {
    if (!signal.aborted) sidebarList.replaceChildren(errorBanner(err));
  }
}

function renderBqlResult(host, res, { onPage }) {
  const cols = res.columns || [];
  const rows = res.rows || [];
  const total = res.total_count ?? rows.length;
  const limit = res.limit || 200;
  const offset = res.offset || 0;

  const table = el('table', { class: 'ob-table' },
    el('thead', {},
      el('tr', {},
        cols.map((c) => el('th', { scope: 'col', text: c.name || String(c) })),
      ),
    ),
    el('tbody', {},
      rows.map((row) =>
        el('tr', {},
          (Array.isArray(row) ? row : []).map((cell) =>
            el('td', { class: 'mono', text: formatCellValue(cell) }),
          ),
        ),
      ),
    ),
  );

  const pager = el('div', { class: 'ob-pager' },
    el('span', { class: 'mono', text: `${formatCount(rows.length)} of ${formatCount(total)} rows · ${res.engine || 'BQL'} · ${formatLatency(res.elapsed_us)}` }),
    el('div', { class: 'ob-toolbar' },
      offset > 0 ? el('button', { type: 'button', class: 'ob-btn ob-btn--sm', text: 'Prev', onClick: () => onPage(Math.max(0, offset - limit)) }) : null,
      offset + limit < total ? el('button', { type: 'button', class: 'ob-btn ob-btn--sm', text: 'Next', onClick: () => onPage(offset + limit) }) : null,
    ),
  );

  host.replaceChildren(
    el('div', { class: 'ob-card' },
      rows.length > 0 ? tableWrap(table, 'BQL query results') : el('div', { class: 'ob-empty', text: 'Query returned 0 rows.' }),
      pager,
    ),
  );
}

// ============================================================================
// 6. LEDGER & STATS WORKSPACE
// ============================================================================
function releaseLink(releaseUrl) {
  try {
    const url = new URL(releaseUrl);
    if (url.origin === 'https://github.com' && !url.username && !url.password && !url.search && !url.hash
      && /^\/[^/]+\/[^/]+\/releases\/tag\/[^/]+$/.test(url.pathname)) {
      return el('a', { href: url.href, target: '_blank', rel: 'noopener noreferrer', text: 'View release on GitHub' });
    }
  } catch {
    // An invalid release URL is not a link.
  }
  return null;
}

function updateDetails(update, signal) {
  const details = [releaseLink(update.release_url)];
  if (update.notes_summary) {
    details.push(el('p', { class: 'text-secondary', text: update.notes_summary }));
  }
  if (update.install_hint) {
    details.push(el('p', { class: 'text-secondary', text: update.install_hint }));
    return details;
  }
  const command = el('input', {
    type: 'text', class: 'ob-input mono', readonly: true, size: update.update_command.length,
    'aria-label': 'Terminal update command', value: update.update_command,
  });
  const feedback = el('span', { role: 'status', class: 'text-secondary' });
  const copy = el('button', {
    type: 'button', class: 'ob-btn', text: 'Copy update command',
    onClick: async () => {
      try {
        await copyToClipboard(command.value);
        if (!signal.aborted) feedback.textContent = 'Command copied.';
      } catch {
        if (signal.aborted) return;
        command.focus();
        command.select();
        feedback.textContent = 'Clipboard unavailable. Copy the selected command manually.';
      }
    },
  });
  details.push(el('div', { class: 'ob-toolbar' }, command, copy, feedback));
  return details;
}

function renderUpdateCheck(currentVersion, signal) {
  const status = el('span', { role: 'status', class: 'text-secondary' });
  const details = el('div', { class: 'ob-update-details', hidden: true });
  let checking = false;
  const check = el('button', {
    type: 'button', class: 'ob-btn', text: 'Check for updates',
    'aria-describedby': 'ledger-update-privacy',
    onClick: async () => {
      if (checking) return;
      checking = true;
      check.setAttribute('aria-disabled', 'true');
      details.hidden = true;
      status.textContent = 'Checking GitHub for updates…';
      try {
        const update = await apiJson('api/update/check', {
          headers: { 'X-OpenBeans-Action': 'check-update' },
          signal,
        });
        if (signal.aborted) return;
        if (update.update_available) {
          status.textContent = `Update available: v${update.latest_version}`;
          details.replaceChildren(...updateDetails(update, signal).filter(Boolean));
          details.hidden = false;
        } else {
          status.textContent = `Up to date (v${update.current_version})`;
        }
      } catch (err) {
        if (!signal.aborted) {
          status.textContent = err instanceof ApiError ? err.message : 'Could not check for updates. Try again.';
        }
      } finally {
        checking = false;
        check.removeAttribute('aria-disabled');
      }
    },
  });
  return el('section', { class: 'ob-card', 'aria-labelledby': 'ledger-update-title' },
    el('div', { class: 'ob-card-head' },
      el('div', {},
        el('h2', { class: 'ob-card-title', id: 'ledger-update-title', text: 'OpenBeans updates' }),
        el('p', { class: 'ob-card-sub', id: 'ledger-update-privacy', text: 'Checks GitHub only when you ask.' }),
      ),
      el('div', { class: 'ob-toolbar' },
        el('span', { class: 'ob-pill mono', text: `Current version v${currentVersion}` }),
        check,
        status,
      ),
    ),
    details,
  );
}

export async function renderLedger(root, ctx, signal) {
  const ls = ctx.state.ledgerTab || 'manifest';
  root.replaceChildren(loadingCard('Loading ledger statistics...'));

  try {
    const data = await apiJson('api/ledger', {
      query: { limit: 100, offset: ctx.state.ledgerOffset || 0 },
      signal,
    });
    if (signal.aborted) return;

    const counts = data.counts || {};
    const lm = data.load_metrics || {};
    const totals = data.totals || {};

    const rebuildBtn = el('button', {
      type: 'button',
      class: 'ob-btn ob-btn--sm',
      disabled: ctx.state.readOnly,
      title: ctx.state.readOnly ? 'Disabled in read-only mode' : 'Rebuild SQLite store cache',
      onClick: async () => {
        try {
          rebuildBtn.disabled = true;
          await apiJson('api/cache/rebuild', { method: 'POST', body: {} });
          ctx.toast('Cache rebuilt successfully.', 'success');
          await ctx.loadHealth();
          ctx.refreshWorkspace();
        } catch (err) {
          ctx.toast(err.message || 'Cache rebuild failed', 'error');
        } finally {
          rebuildBtn.disabled = ctx.state.readOnly;
        }
      },
    }, icon('refresh', 14), 'Rebuild Cache');

    const head = el('div', { class: 'ob-page-head' },
      el('div', {},
        el('h1', { class: 'ob-page-title', text: 'Ledger & Stats' }),
        el('div', { class: 'ob-page-meta mono', text: `Revision #${data.revision ?? 0} · ${formatCount(counts.total)} total entries` }),
      ),
      el('div', { class: 'ob-toolbar' }, rebuildBtn),
    );

    // Top 2-col: Entries per Type + Cache Telemetry
    const countRows = Object.entries(counts).map(([k, v]) =>
      el('tr', {},
        el('th', { scope: 'row', text: k.replace(/_/g, ' ') }),
        el('td', { class: 'ob-amount text-right', text: formatCount(v) }),
      ),
    );
    const countsCard = el('section', { class: 'ob-card' },
      el('h2', { class: 'ob-card-title', text: 'Entries per Type' }),
      tableWrap(
        el('table', { class: 'ob-table' },
          el('thead', {}, el('tr', {}, el('th', { scope: 'col', text: 'Directive Type' }), el('th', { scope: 'col', class: 'text-right', text: 'Count' }))),
          el('tbody', {}, countRows),
        ),
        'Entries per type',
      ),
    );

    const telemetryCard = el('section', { class: 'ob-card' },
      el('h2', { class: 'ob-card-title', text: 'Cache Telemetry' }),
      el('div', { class: 'ob-kv-grid mono' },
        el('span', { class: 'ob-kv-key', text: 'Cache Hit' }),
        el('span', { text: lm.cache_hit ? 'Yes (warm)' : 'No (cold parse)' }),
        el('span', { class: 'ob-kv-key', text: 'Incremental' }),
        el('span', { text: lm.incremental ? 'Yes' : 'No' }),
        el('span', { class: 'ob-kv-key', text: 'Delta Txns' }),
        el('span', { text: formatCount(lm.delta_txns ?? 0) }),
        el('span', { class: 'ob-kv-key', text: 'Load Latency' }),
        el('span', { text: formatLatency(lm.elapsed_us ?? 0) }),
        el('span', { class: 'ob-kv-key', text: 'Revision' }),
        el('span', { text: `#${data.revision ?? 0}` }),
      ),
    );

    // Sub-sections tabs
    const sections = [
      ['manifest', `Manifest (${formatCount(totals.manifest ?? (data.manifest || []).length)})`],
      ['budgets', `Budgets & Custom (${formatCount((totals.budgets ?? (data.budgets || []).length) + (totals.customs ?? (data.customs || []).length))})`],
      ['assertions', `Assertions (${formatCount(totals.assertions ?? (data.assertions || []).length)})`],
      ['notes', `Notes (${formatCount(totals.notes ?? (data.notes || []).length)})`],
      ['diagnostics', `Diagnostics (${formatCount(totals.diagnostics ?? (data.diagnostics || []).length)})`],
    ];

    const seg = el('div', { class: 'ob-seg', role: 'tablist', 'aria-label': 'Ledger sections' },
      sections.map(([id, label]) =>
        el('button', {
          type: 'button',
          role: 'tab',
          'aria-selected': ls === id ? 'true' : 'false',
          class: `ob-seg-btn${ls === id ? ' is-active' : ''}`,
          text: label,
          onClick: () => {
            ctx.state.ledgerTab = id;
            ctx.state.ledgerOffset = 0;
            ctx.refreshWorkspace();
          },
        }),
      ),
    );

    let sectionContent;
    if (ls === 'manifest') {
      const items = data.manifest || [];
      sectionContent = tableWrap(
        el('table', { class: 'ob-table' },
          el('thead', {}, el('tr', {},
            el('th', { scope: 'col', text: 'Relative File' }),
            el('th', { scope: 'col', class: 'text-right', text: 'Size (bytes)' }),
            el('th', { scope: 'col', text: 'SHA-256' }),
          )),
          el('tbody', {}, items.map((m) => el('tr', {},
            el('td', { class: 'mono', text: m.file }),
            el('td', { class: 'ob-amount text-right', text: formatCount(m.size) }),
            el('td', { class: 'mono text-muted', text: (m.sha256 || '').slice(0, 16) }),
          ))),
        ),
        'Parsed source manifest',
      );
    } else if (ls === 'budgets') {
      const budgets = data.budgets || [];
      const customs = data.customs || [];
      const combined = [...budgets, ...customs].map(({ custom_type, date, values: [title, ...detail] }) => ({
        kind: custom_type, date, title, detail: detail.join(' '),
      }));
      sectionContent = combined.length > 0
        ? tableWrap(
            el('table', { class: 'ob-table' },
              el('thead', {}, el('tr', {},
                el('th', { scope: 'col', text: 'Date' }),
                el('th', { scope: 'col', text: 'Kind' }),
                el('th', { scope: 'col', text: 'Account / Name' }),
                el('th', { scope: 'col', text: 'Detail' }),
              )),
              el('tbody', {}, combined.map((r) => el('tr', {},
                el('td', { class: 'ob-date ob-cell-nowrap', text: r.date }),
                el('td', { class: 'mono', text: r.kind }),
                el('td', { class: 'mono', text: r.title }),
                el('td', { class: 'mono text-secondary', text: r.detail }),
              ))),
            ),
            'Budgets and custom directives',
          )
        : el('div', { class: 'ob-empty', text: 'No budget or custom directives.' });
    } else if (ls === 'assertions') {
      const list = data.assertions || [];
      sectionContent = list.length > 0
        ? tableWrap(
            el('table', { class: 'ob-table' },
              el('thead', {}, el('tr', {},
                el('th', { scope: 'col', text: 'Date' }),
                el('th', { scope: 'col', text: 'Account' }),
                el('th', { scope: 'col', class: 'text-right', text: 'Expected' }),
                el('th', { scope: 'col', text: 'Source' }),
              )),
              el('tbody', {}, list.map((a) => el('tr', {},
                el('td', { class: 'ob-date ob-cell-nowrap', text: a.date }),
                el('td', { class: 'mono' },
                  el('button', { type: 'button', class: 'ob-link-btn mono', text: a.account, onClick: () => ctx.openJournal({ account: a.account }) }),
                ),
                el('td', { class: 'ob-amount text-right ob-cell-nowrap', text: formatAmountObj(a.amount || a.expected) }),
                el('td', { class: 'mono text-muted', text: a.source ? `${a.source.file}:${a.source.line}` : '' }),
              ))),
            ),
            'Balance assertions',
          )
        : el('div', { class: 'ob-empty', text: 'No balance assertions found.' });
    } else if (ls === 'notes') {
      const list = data.notes || [];
      sectionContent = list.length > 0
        ? tableWrap(
            el('table', { class: 'ob-table' },
              el('thead', {}, el('tr', {},
                el('th', { scope: 'col', text: 'Date' }),
                el('th', { scope: 'col', text: 'Account' }),
                el('th', { scope: 'col', text: 'Comment' }),
              )),
              el('tbody', {}, list.map((n) => el('tr', {},
                el('td', { class: 'ob-date ob-cell-nowrap', text: n.date }),
                el('td', { class: 'mono', text: n.account }),
                el('td', { text: n.comment || n.text || '' }),
              ))),
            ),
            'Ledger notes',
          )
        : el('div', { class: 'ob-empty', text: 'No notes in ledger.' });
    } else {
      const list = data.diagnostics || [];
      sectionContent = list.length > 0
        ? tableWrap(
            el('table', { class: 'ob-table' },
              el('thead', {}, el('tr', {},
                el('th', { scope: 'col', text: 'Severity' }),
                el('th', { scope: 'col', text: 'Message' }),
                el('th', { scope: 'col', text: 'Source' }),
              )),
              el('tbody', {}, list.map((d) => {
                const sev = String(d.severity || 'Info');
                const cls = sev.toLowerCase() === 'error' ? 'ob-pill ob-pill--red' : 'ob-pill ob-pill--amber';
                return el('tr', {},
                  el('td', {}, el('span', { class: cls, text: sev })),
                  el('td', { text: d.message || '' }),
                  el('td', { class: 'mono text-muted', text: d.source ? `${d.source.file}:${d.source.line}` : '' }),
                );
              })),
            ),
            'Ledger diagnostics',
          )
        : el('div', { class: 'ob-empty', text: 'Zero diagnostics. Ledger is clean!' });
    }

    const sectionTotal = ls === 'budgets' ? Math.max(totals.budgets, totals.customs) : totals[ls];
    const sectionCard = el('section', { class: 'ob-card' },
      el('div', { class: 'ob-card-head' }, seg),
      sectionContent,
      pageNav(data, sectionTotal, (offset) => {
        ctx.state.ledgerOffset = offset;
        ctx.refreshWorkspace();
      }),
    );

    root.replaceChildren(
      head,
      renderUpdateCheck(ctx.state.health.version, signal),
      el('div', { class: 'ob-grid-2' }, countsCard, telemetryCard),
      sectionCard,
    );
  } catch (err) {
    if (!signal.aborted) root.replaceChildren(errorBanner(err, () => ctx.refreshWorkspace()));
  }
}

// ============================================================================
// 7. TRIAGE WORKSPACE (Pending `!` Queue + Inline Edit + Diff + Approve)
// ============================================================================
export async function renderTriage(root, ctx, signal) {
  const tr = ctx.state.triage;
  root.replaceChildren(loadingCard('Loading triage queue...'));

  try {
    const [data, meta] = await Promise.all([
      apiJson('api/triage', { query: { limit: 100, offset: tr.offset }, signal }),
      ctx.ensureQuickAddMeta(signal),
    ]);
    if (signal.aborted) return;

    const rows = data.rows || [];
    tr.rows = rows;
    if (tr.selectedIdx >= rows.length) tr.selectedIdx = Math.max(0, rows.length - 1);
    if (!rows.length && tr.offset > 0) {
      tr.offset = Math.max(0, tr.offset - data.limit);
      ctx.refreshWorkspace();
      return;
    }

    const accountListId = 'triage-accounts-datalist';
    const datalist = el('datalist', { id: accountListId },
      ((meta && meta.accounts) || []).map((a) => el('option', { value: a })),
    );

    const head = el('div', { class: 'ob-page-head' },
      el('div', {},
        el('h1', { class: 'ob-page-title', text: 'Triage Queue' }),
        el('div', { class: 'ob-page-meta', text: 'Review pending (!) transactions · j/k navigate · a approve' }),
      ),
      el('span', { class: 'ob-pill ob-pill--amber mono', text: `${formatCount(data.total_count ?? rows.length)} pending` }),
    );

    if (rows.length === 0) {
      root.replaceChildren(
        head,
        el('div', { class: 'ob-card' },
          el('div', { class: 'ob-empty' },
            icon('check', 24),
            el('strong', { text: 'Inbox zero! No pending (!) transactions to triage.' }),
          ),
        ),
      );
      return;
    }

    const queueHost = el('div', { class: 'ob-sidebar-list' });
    const detailHost = el('div', { class: 'ob-card' });

    function drawQueue() {
      queueHost.replaceChildren(
        ...rows.map((r, idx) =>
          el('button', {
            type: 'button',
            class: `ob-sidebar-item${idx === tr.selectedIdx ? ' is-active' : ''}`,
            onClick: () => {
              tr.selectedIdx = idx;
              tr.preview = null;
              drawQueue();
              drawDetail();
            },
          },
            el('div', { class: 'ob-triage-row-grid' },
              el('strong', { class: 'ob-cell-truncate', text: r.payee || r.narration || '(untitled)' }),
              el('span', { class: 'ob-date text-muted', text: r.date }),
            ),
            el('span', { class: 'text-secondary ob-cell-truncate', text: r.narration || '' }),
          ),
        ),
      );
    }

    async function drawDetail() {
      const item = rows[tr.selectedIdx];
      if (!item) return;

      const narrationInput = el('input', {
        type: 'text',
        class: 'ob-input',
        value: item.narration || '',
        'aria-label': 'Transaction narration',
        readOnly: ctx.state.readOnly,
      });
      const postingEdits = (item.postings || []).map((p) => ({
        index: p.index,
        account: p.account,
        amount: p.amount,
        commodity: p.commodity,
      }));

      const diffHost = el('div', {});
      let currentPreview = null;
      let previewVersion = 0;
      function invalidatePreview() {
        previewVersion += 1;
        currentPreview = null;
        diffHost.replaceChildren();
      }

      async function requestPreview() {
        invalidatePreview();
        const version = previewVersion;
        diffHost.replaceChildren(el('div', { class: 'text-muted', text: 'Generating unified diff...' }));
        try {
          const prev = await apiJson('api/triage/preview', {
            method: 'POST',
            signal,
            body: {
              id: item.id,
              revision: data.revision,
              narration: narrationInput.value,
              postings: postingEdits.map((p) => ({ index: p.index, account: p.account })),
            },
          });
          if (signal.aborted || version !== previewVersion) return;
          currentPreview = prev;
          diffHost.replaceChildren(
            el('div', { class: 'ob-card-sub mono', text: `Target: ${prev.target_file} · SHA ${String(prev.expected_sha256 || '').slice(0, 12)}` }),
            formatUnifiedDiff(prev.unified_diff),
          );
          return prev;
        } catch (err) {
          if (signal.aborted || version !== previewVersion) return;
          diffHost.replaceChildren(errorBanner(err));
          return null;
        }
      }

      async function commitApprove(advance) {
        if (ctx.state.readOnly) {
          ctx.toast('Server is running in read-only mode.', 'error');
          return;
        }
        const prev = currentPreview;
        if (!prev) {
          await requestPreview();
          return;
        }
        try {
          const res = await apiJson('api/triage/commit', {
            method: 'POST',
            body: { preview_id: prev.preview_id },
          });
          if (res.reloaded === false) {
            ctx.toast('Approved in file, but live reload did not finish yet. Refresh to verify.', 'error');
          } else {
            ctx.toast('Transaction approved (*).', 'success');
          }
          await ctx.loadHealth();
          if (!advance && tr.selectedIdx > 0) tr.selectedIdx -= 1;
          ctx.refreshWorkspace();
        } catch (err) {
          ctx.toast(err.message || 'Commit failed', 'error');
        }
      }

      tr.approveCurrent = () => commitApprove(true);
      tr.moveSelection = (delta) => {
        const next = Math.max(0, Math.min(rows.length - 1, tr.selectedIdx + delta));
        if (next !== tr.selectedIdx) {
          tr.selectedIdx = next;
          drawQueue();
          drawDetail();
        }
      };

      const postingsEl = el('div', { class: 'ob-budget-list' },
        postingEdits.map((p) => {
          const acctInput = el('input', {
            type: 'text',
            class: 'ob-input mono',
            list: accountListId,
            value: p.account,
            'aria-label': `Posting ${p.index} account`,
            readOnly: ctx.state.readOnly,
          });
          acctInput.addEventListener('input', () => {
            p.account = acctInput.value;
            invalidatePreview();
          });
          return el('div', { class: 'ob-triage-row-grid' },
            acctInput,
            el('span', { class: 'ob-amount ob-cell-nowrap', text: p.amount != null ? formatMoney(p.amount, p.commodity || '') : '(auto)' }),
          );
        }),
      );

      narrationInput.addEventListener('input', invalidatePreview);

      detailHost.replaceChildren(
        el('div', { class: 'ob-card-head' },
          el('div', {},
            el('h2', { class: 'ob-card-title', text: `${item.date} · ${item.payee || '(no payee)'}` }),
            el('div', { class: 'ob-card-sub mono', text: `ID ${item.id}` }),
          ),
          el('button', {
            type: 'button',
            class: 'ob-btn ob-btn--sm',
            text: 'Inspect Source',
            onClick: () => ctx.inspectTransaction(item.id),
          }),
        ),
        ctx.state.readOnly
          ? el('div', { class: 'ob-banner ob-banner--warn', text: 'Read-only mode: inspect pending transactions without editing or approving.' })
          : null,
        el('div', { class: 'ob-field' },
          el('label', { class: 'ob-field-label', text: 'Narration' }),
          narrationInput,
        ),
        el('div', { class: 'ob-field' },
          el('label', { class: 'ob-field-label', text: 'Postings' }),
          postingsEl,
        ),
        el('div', { class: 'ob-toolbar' },
          el('button', { type: 'button', class: 'ob-btn', text: 'Preview Diff', disabled: ctx.state.readOnly, onClick: requestPreview }),
          el('button', {
            type: 'button',
            class: 'ob-btn',
            disabled: ctx.state.readOnly,
            text: 'Approve (*)',
            onClick: () => commitApprove(false),
          }),
          el('button', {
            type: 'button',
            class: 'ob-btn ob-btn--primary',
            disabled: ctx.state.readOnly,
            text: 'Approve & Next (a)',
            onClick: () => commitApprove(true),
          }),
        ),
        diffHost,
      );

      // Auto-load initial diff preview for rapid triage
      if (!ctx.state.readOnly) requestPreview();
    }

    drawQueue();
    drawDetail();

    root.replaceChildren(
      datalist,
      head,
      el('div', { class: 'ob-grid-sidebar' },
        el('aside', { class: 'ob-card' },
          el('h2', { class: 'ob-card-title', text: 'Pending Queue' }),
          queueHost,
          pageNav(data, data.total_count, (offset) => {
            tr.offset = offset;
            tr.selectedIdx = 0;
            ctx.refreshWorkspace();
          }),
        ),
        detailHost,
      ),
    );
  } catch (err) {
    if (!signal.aborted) root.replaceChildren(errorBanner(err, () => ctx.refreshWorkspace()));
  }
}

// ============================================================================
// 8. IMPORT WORKSPACE (camt.053 / MT940 / CSV Upload + Staged Diff + Commit)
// ============================================================================
export async function renderImport(root, ctx, signal) {
  if (ctx.state.readOnly) {
    root.replaceChildren(
      el('h1', { class: 'ob-page-title', text: 'Import Statement' }),
      el('div', { class: 'ob-banner ob-banner--warn', text: 'Read-only mode: statement upload and import are disabled.' }),
    );
    return;
  }
  const imp = ctx.state.importState;
  const meta = await ctx.ensureQuickAddMeta(signal);
  if (signal.aborted) return;

  const accountListId = 'import-accounts-datalist';
  const datalist = el('datalist', { id: accountListId },
    ((meta && meta.accounts) || []).map((a) => el('option', { value: a })),
  );

  const targetAccountInput = el('input', {
    type: 'text',
    class: 'ob-input mono',
    list: accountListId,
    value: imp.targetAccount || (meta && meta.default_account) || '',
    placeholder: 'Assets:US:Checking',
    'aria-label': 'Target bank account',
    disabled: Boolean(imp.parsed),
    title: imp.parsed ? 'Clear the staged statement to choose another account' : '',
  });
  targetAccountInput.addEventListener('input', () => {
    imp.targetAccount = targetAccountInput.value.trim();
  });

  const targetFileSelect = el('select', { class: 'ob-select mono', 'aria-label': 'Target ledger file' },
    ((meta && meta.target_files) || []).map((tf) =>
      el('option', {
        value: tf.id,
        text: tf.path,
        selected: (imp.targetFile || (meta && meta.default_target_file)) === tf.id,
      }),
    ),
  );
  targetFileSelect.addEventListener('change', () => {
    imp.targetFile = targetFileSelect.value;
  });

  const fileInput = el('input', {
    type: 'file',
    accept: '.xml,.mt940,.sta,.csv,.txt',
    class: 'sr-only',
    id: 'import-file-input',
  });

  async function handleFile(file) {
    if (!file) return;
    try {
      const text = await file.text();
      const parsed = await apiJson('api/import/parse', {
        method: 'POST',
        body: {
          filename: file.name,
          text,
          target_account: targetAccountInput.value.trim() || undefined,
        },
      });
      imp.parsed = parsed;
      imp.preview = null;
      if (parsed.target_account) imp.targetAccount = parsed.target_account;
      ctx.refreshWorkspace();
    } catch (err) {
      ctx.toast(err.message || 'Statement parse failed', 'error');
    }
  }

  fileInput.addEventListener('change', () => {
    if (fileInput.files && fileInput.files[0]) handleFile(fileInput.files[0]);
  });

  const dropzone = el('div', { class: 'ob-dropzone' },
    icon('import', 24),
    el('strong', { text: 'Drop camt.053 (.xml), MT940 (.mt940), or CSV statement here' }),
    el('div', { class: 'ob-toolbar' },
      el('label', { for: 'import-file-input', class: 'ob-btn ob-btn--primary', text: 'Choose Statement File' }),
      el('button', {
        type: 'button',
        class: 'ob-btn',
        text: 'Load Sample Bank Statement',
        onClick: async () => {
          try {
            const parsed = await apiJson('api/import/sample', {
              method: 'POST',
              body: { target_account: targetAccountInput.value.trim() || undefined },
            });
            imp.parsed = parsed;
            imp.preview = null;
            if (parsed.target_account) imp.targetAccount = parsed.target_account;
            ctx.refreshWorkspace();
          } catch (err) {
            ctx.toast(err.message || 'Sample import failed', 'error');
          }
        },
      }),
    ),
    fileInput,
  );

  dropzone.addEventListener('dragover', (e) => {
    e.preventDefault();
    dropzone.classList.add('is-dragover');
  });
  dropzone.addEventListener('dragleave', () => dropzone.classList.remove('is-dragover'));
  dropzone.addEventListener('drop', (e) => {
    e.preventDefault();
    dropzone.classList.remove('is-dragover');
    if (e.dataTransfer && e.dataTransfer.files && e.dataTransfer.files[0]) {
      handleFile(e.dataTransfer.files[0]);
    }
  });

  const head = el('div', { class: 'ob-page-head' },
    el('div', {},
      el('h1', { class: 'ob-page-title', text: 'Import Statement' }),
      el('div', { class: 'ob-page-meta', text: 'Parse bank files, deduplicate, edit counter-accounts, and append atomically' }),
    ),
  );

  const setupCard = el('section', { class: 'ob-card' },
    el('div', { class: 'ob-form-grid' },
      el('div', { class: 'ob-field' },
        el('label', { class: 'ob-field-label', text: 'Target Account' }),
        targetAccountInput,
      ),
      el('div', { class: 'ob-field' },
        el('label', { class: 'ob-field-label', text: 'Append To File' }),
        targetFileSelect,
      ),
    ),
    dropzone,
  );

  const nodes = [datalist, head, setupCard];

  if (imp.parsed) {
    const p = imp.parsed;
    const rows = p.rows || [];
    const selectedCount = () => rows.filter((r) => r.selected).length;

    const previewHost = el('div', {});
    let previewVersion = 0;
    imp.preview = null;
    const commitBtn = el('button', {
      type: 'button',
      class: 'ob-btn ob-btn--primary',
      disabled: true,
      text: `Append ${selectedCount()} Transactions`,
      onClick: async () => {
        const prev = imp.preview;
        if (!prev) return;
        commitBtn.disabled = true;
        imp.preview = null;
        try {
          const res = await apiJson('api/import/commit', {
            method: 'POST',
            body: { preview_id: prev.preview_id },
          });
          if (res.reloaded === false) {
            ctx.toast(`Appended ${res.count ?? selectedCount()} transactions to ${res.target_file}, but reload did not finish yet. Refresh to verify.`, 'error');
          } else {
            ctx.toast(`Appended ${res.count ?? selectedCount()} transactions to ${res.target_file}.`, 'success');
          }
          imp.parsed = null;
          imp.preview = null;
          await ctx.loadHealth();
          ctx.refreshWorkspace();
        } catch (err) {
          ctx.toast(err.message || 'Import commit failed', 'error');
          previewHost.replaceChildren(errorBanner(err));
        }
      },
    });

    function syncCommitLabel() {
      const n = selectedCount();
      commitBtn.textContent = `Append ${n} Transaction${n === 1 ? '' : 's'}`;
      commitBtn.disabled = !imp.preview || n === 0;
    }

    function invalidatePreview() {
      previewVersion += 1;
      imp.preview = null;
      previewHost.replaceChildren();
      syncCommitLabel();
    }
    const schedulePreview = debounce(generatePreview, 250);
    function refreshPreview() {
      invalidatePreview();
      schedulePreview();
    }
    targetFileSelect.addEventListener('change', refreshPreview);

    async function generatePreview() {
      if (signal.aborted || !selectedCount()) return;
      invalidatePreview();
      const version = previewVersion;
      previewHost.replaceChildren(el('div', { class: 'text-muted', text: 'Generating batch diff preview...' }));
      try {
        const prev = await apiJson('api/import/preview', {
          method: 'POST',
          signal,
          body: {
            import_id: p.import_id,
            target_file: targetFileSelect.value || undefined,
            rows: rows.map((r) => ({ index: r.index, selected: Boolean(r.selected), account: r.account })),
          },
        });
        if (signal.aborted || version !== previewVersion) return;
        imp.preview = prev;
        syncCommitLabel();
        previewHost.replaceChildren(
          el('div', { class: 'ob-card-sub mono', text: `Target: ${prev.target_file} · ${prev.count} transactions · SHA ${String(prev.expected_sha256 || '').slice(0, 12)}` }),
          formatUnifiedDiff(prev.unified_diff),
        );
        return prev;
      } catch (err) {
        if (signal.aborted || version !== previewVersion) return;
        previewHost.replaceChildren(errorBanner(err));
        return null;
      }
    }

    const balText = (b) => b && b.amount ? `${b.date}: ${formatAmountObj(b.amount)}` : '-';
    const summaryBanner = el('div', { class: `ob-banner${p.balance_tied === false ? ' ob-banner--warn' : ''}` },
      el('div', { class: 'ob-toolbar mono' },
        el('span', { class: 'ob-pill ob-pill--blue', text: p.format || 'Statement' }),
        el('span', { text: p.filename || '' }),
        el('span', { text: `Open ${balText(p.opening_balance)}` }),
        el('span', { text: `Close ${balText(p.closing_balance)}` }),
        p.balance_tied === true ? el('span', { class: 'ob-pill ob-pill--green', text: 'Balance tied' }) : null,
        p.balance_tied === false ? el('span', { class: 'ob-pill ob-pill--amber', text: 'Balance mismatch' }) : null,
      ),
      el('button', {
        type: 'button',
        class: 'ob-btn ob-btn--sm',
        text: 'Clear Statement',
        onClick: () => {
          imp.parsed = null;
          imp.preview = null;
          ctx.refreshWorkspace();
        },
      }),
    );

    const tbody = el('tbody', {},
      rows.map((r) => {
        const cb = el('input', {
          type: 'checkbox',
          checked: Boolean(r.selected),
          'aria-label': `Select row ${r.index}`,
        });
        cb.addEventListener('change', () => {
          r.selected = cb.checked;
          refreshPreview();
        });

        const acctInput = el('input', {
          type: 'text',
          class: 'ob-input mono',
          list: accountListId,
          value: r.account || '',
          'aria-label': `Counter-account for row ${r.index}`,
        });
        acctInput.addEventListener('input', () => {
          r.account = acctInput.value;
          refreshPreview();
        });

        let statusBadge = el('span', { class: 'ob-pill ob-pill--green', text: 'New' });
        if (r.status === 'possible_duplicate') {
          statusBadge = el('span', { class: 'ob-pill ob-pill--amber', title: r.status_reason || '', text: 'Duplicate?' });
        } else if (r.status === 'transfer_candidate') {
          statusBadge = el('span', { class: 'ob-pill ob-pill--blue', title: r.status_reason || '', text: 'Transfer' });
        }

        return el('tr', {},
          el('td', {}, el('label', {}, cb)),
          el('td', { class: 'ob-date ob-cell-nowrap', text: r.date }),
          el('td', {}, statusBadge),
          el('td', {},
            el('div', {}, el('strong', { text: r.payee || '' })),
            el('div', { class: 'text-secondary', text: r.narration || '' }),
          ),
          el('td', { class: `ob-amount text-right ob-cell-nowrap ${signClass(r.amount)}`, text: formatMoney(r.amount, r.commodity) }),
          el('td', {}, acctInput),
        );
      }),
    );

    const table = el('table', { class: 'ob-table' },
      el('thead', {},
        el('tr', {},
          el('th', { scope: 'col', text: 'Inc' }),
          el('th', { scope: 'col', text: 'Date' }),
          el('th', { scope: 'col', text: 'Status' }),
          el('th', { scope: 'col', text: 'Payee & Narration' }),
          el('th', { scope: 'col', class: 'text-right', text: 'Amount' }),
          el('th', { scope: 'col', text: 'Counter-Account' }),
        ),
      ),
      tbody,
    );

    const stagedCard = el('section', { class: 'ob-card' },
      summaryBanner,
      (p.warnings && p.warnings.length > 0)
        ? el('div', { class: 'ob-banner ob-banner--warn', text: p.warnings.join(' · ') })
        : null,
      tableWrap(table, 'Staged import transactions'),
      el('div', { class: 'ob-toolbar' },
        el('button', { type: 'button', class: 'ob-btn', text: 'Preview Batch Diff', onClick: generatePreview }),
        commitBtn,
        el('span', { class: 'ob-card-sub', text: 'Review the batch diff before appending.' }),
      ),
      previewHost,
    );

    nodes.push(stagedCard);
    schedulePreview();
  }

  root.replaceChildren(...nodes);
}
