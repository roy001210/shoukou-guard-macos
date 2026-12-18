(function () {
  "use strict";

  const tauri = window.__TAURI__;
  const invoke = tauri && tauri.core && tauri.core.invoke;
  const listen = tauri && tauri.event && tauri.event.listen;
  const $ = (id) => document.getElementById(id);

  const state = {
    snap: null,
    confirmed: false,
    modalMode: null,
    busy: { login: false, logout: false, load: false, start: false, stop: false, logs: false },
  };

  const EMPTY_GUARD = {
    runId: "", phase: "idle", message: "尚未启用值守",
    bidAmountCents: null, bidAmount: null, startedAtMs: null, detectedAtMs: null,
    submittedAtMs: null, acceptedAtMs: null, detectedToAcceptMs: null,
    attempts: 0, paddle: null, verifiedInHistory: false, acceptedBidder: null,
    acceptedRecordTime: null, error: null, progress: null, events: [],
  };

  function esc(value) {
    return String(value == null ? "" : value).replace(/[&<>"']/g, (c) => ({
      "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#39;",
    }[c]));
  }

  function fmtNumber(cents) {
    const n = Math.abs(Math.trunc(Number(cents) || 0));
    const whole = Math.floor(n / 100).toLocaleString("en-US");
    const frac = String(n % 100).padStart(2, "0");
    return frac === "00" ? whole : `${whole}.${frac}`;
  }

  function fmtCny(cents) {
    return `¥${fmtNumber(cents)}`;
  }

  function fmtCny2(cents) {
    const n = Math.abs(Math.trunc(Number(cents) || 0));
    return `¥${Math.floor(n / 100).toLocaleString("en-US")}.${String(n % 100).padStart(2, "0")}`;
  }

  function centsForInput(cents) {
    const n = Math.trunc(Number(cents) || 0);
    return n % 100 === 0 ? String(n / 100) : `${Math.floor(n / 100)}.${String(n % 100).padStart(2, "0")}`;
  }

  function parseMoneyInput(raw) {
    const cleaned = String(raw || "").replace(/[¥￥,，\s]/g, "");
    const m = /^(\d+)(?:\.(\d{1,2}))?$/.exec(cleaned);
    if (!m) return null;
    const whole = Number(m[1]);
    const frac = Number(((m[2] || "") + "00").slice(0, 2));
    const cents = whole * 100 + frac;
    return Number.isSafeInteger(cents) ? cents : null;
  }

  function clock(ms) {
    if (!ms) return "";
    const d = new Date(ms);
    return `${String(d.getHours()).padStart(2, "0")}:${String(d.getMinutes()).padStart(2, "0")}:${String(d.getSeconds()).padStart(2, "0")}`;
  }

  function duration(ms) {
    if (ms == null) return "—";
    if (ms < 1000) return `${ms} ms`;
    return `${(ms / 1000).toFixed(2)} 秒`;
  }

  function emptySnapshot() {
    return {
      session: null, preview: null, guard: Object.assign({}, EMPTY_GUARD, { events: [] }),
      serverOffsetMs: 0, logDir: "", apiIsDefault: true,
    };
  }

  function current() {
    return state.snap || emptySnapshot();
  }

  function shortError(err) {
    let text = err == null ? "未知错误" : (typeof err === "string" ? err : (err.message || String(err)));
    return text.replace(/^Error:\s*/i, "");
  }

  function bidEvaluation(s) {
    const p = s.preview;
    if (!p) return { kind: "neutral", cents: null, message: "载入标的后，可校验出价金额。" };
    const raw = $("bidInput").value;
    if (!raw.trim()) return { kind: "neutral", cents: null, message: "请输入预设出价金额。" };
    const cents = parseMoneyInput(raw);
    if (cents == null) return { kind: "bad", cents: null, message: "金额格式不正确，请输入最多两位小数的正数，例如 740000。" };
    if (cents <= 0) return { kind: "bad", cents: null, message: "出价金额必须大于 0。" };
    if (p.incrementCents <= 0) return { kind: "bad", cents, message: "平台返回的加价幅度异常，暂时不能提交。" };
    if (cents <= p.startPriceCents) {
      return { kind: "low", cents, message: `必须高于起拍价，最低可填 ${fmtCny(p.startPriceCents + p.incrementCents)}。` };
    }
    const diff = cents - p.startPriceCents;
    if (diff % p.incrementCents !== 0) {
      return { kind: "step", cents, message: `较起拍价高 ${fmtCny(diff)}，不是加价幅度 ${fmtCny(p.incrementCents)} 的整数倍。` };
    }
    const steps = diff / p.incrementCents;
    return { kind: "ok", cents, message: `金额有效 · 较起拍价高 ${fmtCny(diff)} · ${steps} 个加价档` };
  }

  // ── transient feedback ───────────────────────────────────
  // Only one compact notice is shown at a time, anchored in the top-right
  // corner of the app bar. Normal workflow actions do not create toasts;
  // the persistent UI already reflects their result.
  function showToast(message, type) {
    const stack = $("toastStack");
    if (!stack) return;
    Array.from(stack.children).forEach((el) => el.remove());
    const el = document.createElement("div");
    el.className = `toast${type === "error" ? " is-error" : type === "good" ? " is-good" : ""}`;
    el.setAttribute("role", type === "error" ? "alert" : "status");
    const symbol = document.createElement("span");
    symbol.className = "toast-symbol";
    symbol.textContent = type === "error" ? "!" : type === "good" ? "✓" : "i";
    const text = document.createElement("div");
    text.className = "toast-text";
    text.textContent = message;
    const close = document.createElement("button");
    close.className = "toast-close";
    close.type = "button";
    close.setAttribute("aria-label", "关闭提示");
    close.textContent = "×";
    close.addEventListener("click", () => el.remove());
    el.append(symbol, text, close);
    stack.appendChild(el);
    window.setTimeout(() => {
      if (el.isConnected) el.remove();
    }, type === "error" ? 9000 : 4500);
  }

  // ── app bar / account ────────────────────────────────────
  function taskSummary(s) {
    const g = s.guard || EMPTY_GUARD;
    const p = s.preview;
    if (g.phase === "waiting") return `正在值守：${p ? p.title : "目标标的"} · 预设出价 ${fmtCny2(g.bidAmountCents || 0)}`;
    if (g.phase === "submitting") return `正在提交：${fmtCny2(g.bidAmountCents || 0)} · 请稍候`;
    if (g.phase === "success") return "本次任务已完成";
    if (g.phase === "failed") return "本次值守未完成";
    if (g.phase === "stopped") return "值守已停止，未提交出价";
    if (p) return `当前标的：${p.title}`;
    return "单标的 · 一次出价 · 成功即停";
  }

  function renderHeader(s) {
    $("mockChip").hidden = s.apiIsDefault !== false;
    $("taskSummary").textContent = taskSummary(s);
    $("topGuest").hidden = !!s.session;
    $("topAccount").hidden = !s.session;
    if (s.session) {
      $("signedAccount").textContent = s.session.maskedAccount;
      $("signedMeta").textContent = "已登录";
    }
  }

  function renderAccount(s) {
    $("signinCard").hidden = !!s.session;
  }

  // ── target and bid ───────────────────────────────────────
  function statusTone(status) {
    if (status === 2 || status === 3) return "is-info";
    if (status === 4 || status === 8) return "is-danger";
    if (status === 5) return "is-muted";
    return "";
  }

  function statusLabel(status) {
    return ({ 1: "未开始", 2: "自由竞价", 3: "限时竞价", 4: "已流拍", 5: "已成交", 6: "核实中", 7: "等待拍卖师处理", 8: "已撤拍" }[status] || "状态以官网为准");
  }

  function progressText(s) {
    const p = s.preview;
    const g = s.guard && s.guard.progress;
    if (g && g.activeSeq) return `当前场上：第 ${g.activeSeq} 标 · ${statusLabel(g.activeStatus)}`;
    if (g) return "当前场上：暂无开放标的";
    if (p && p.activeLot) return `当前场上：第 ${p.activeLot.seq} 标 · ${statusLabel(p.activeLot.status)}`;
    return "当前场上：暂无开放标的";
  }

  function eligibilityBlock(s) {
    const p = s.preview;
    if (!s.session) {
      return `<div class="eligibility"><span class="eligibility-icon">i</span><span>登录后核验本标的报名资格与竞买号</span></div>`;
    }
    const e = p.eligibility;
    if (!e) {
      return `<div class="eligibility"><span class="eligibility-icon">i</span><span>正在核验报名资格…</span></div>`;
    }
    let cls = "is-muted", glyph = "i";
    if (e.isEligible) { cls = "is-eligible"; glyph = "✓"; }
    else if (e.state === "pending_deposit") { cls = "is-warn"; glyph = "!"; }
    else if (e.state === "not_registered") { cls = "is-bad"; glyph = "×"; }
    else if (e.state === "unknown") { cls = "is-warn"; glyph = "!"; }
    const sep = e.detail ? `<span class="eligibility-detail"> · ${esc(e.detail)}</span>` : "";
    return `<div class="eligibility ${cls}"><span class="eligibility-icon">${glyph}</span><span><strong>${esc(e.label)}</strong>${sep}</span></div>`;
  }

  function renderTarget(s) {
    const p = s.preview;
    const badge = $("targetStateBadge");
    const content = $("targetContent");
    if (!p) {
      badge.textContent = "未选择";
      content.innerHTML = `<div class="target-empty"><span>尚未载入标的。粘贴拍品详情页链接或输入标的 ID 后，点击“载入标的”。</span></div>`;
      return;
    }
    badge.textContent = `第 ${p.seq} / ${p.totalLots} 标`;
    const statusText = p.statusName || statusLabel(p.status);
    const activeNote = p.status === 2 || p.status === 3
      ? "竞价已开始，不能再设置首口"
      : p.status !== 1 ? "当前状态不可启用首口" : "仅对这一个标的生效";
    const queueClass = progressText(s).includes("暂无") ? "" : " is-live";

    content.innerHTML = `
      <div class="target-summary">
        <div class="target-main">
          <div class="target-title">${esc(p.title)}</div>
          <div class="target-meta"><span>标的 ID ${esc(p.id)}</span><span>${esc(p.auctionName)}</span></div>
        </div>
        <div class="status-text ${statusTone(p.status)}"><i class="status-dot"></i>${esc(statusText)}</div>
      </div>
      <div class="target-metrics">
        <div class="metric"><small>起拍价</small><strong>¥${fmtNumber(p.startPriceCents)}</strong></div>
        <div class="metric"><small>加价幅度</small><strong>¥${fmtNumber(p.incrementCents)}</strong></div>
        <div class="metric"><small>保证金</small><strong>¥${fmtNumber(p.depositCents)}</strong></div>
        <div class="metric"><small>保留价</small><strong>${esc(p.reserveFlag || "以官网为准")}</strong></div>
      </div>
      <div class="target-foot">
        <span class="queue-note${queueClass}">${esc(progressText(s))}</span>
        <span>${esc(activeNote)}</span>
      </div>
      ${eligibilityBlock(s)}
    `;
  }

  function renderBid(s) {
    const ev = bidEvaluation(s);
    const hint = $("bidHint");
    hint.className = `hint-line${ev.kind === "ok" ? " is-good" : (ev.kind === "bad" || ev.kind === "low" || ev.kind === "step") ? " is-bad" : ""}`;
    $("bidHintText").textContent = ev.message;
    const cost = $("costLine");
    if (ev.kind === "ok") {
      const commission = Math.round(ev.cents / 100);
      cost.innerHTML = `若成交：含约 1% 佣金，总支出约 <b>${fmtCny2(ev.cents + commission)}</b>`;
      cost.hidden = false;
    } else {
      cost.hidden = true;
      cost.textContent = "";
    }
    const p = s.preview;
    $("fillMinBtn").textContent = p ? `填入最低有效首口 ${fmtCny(p.startPriceCents + p.incrementCents)}` : "填入最低有效首口";
  }

  // ── right sidebar: status summary + compact log ─────────
  function infoRow(label, value) {
    return `<div class="info-row"><dt>${esc(label)}</dt><dd>${value}</dd></div>`;
  }

  function amountBlock(valueHtml, subtle) {
    return `<div class="amount-summary">
      <div class="amount-label">预设出价</div>
      <div class="amount-value${subtle ? " is-empty" : ""}">${valueHtml}</div>
    </div>`;
  }

  function logRow(e) {
    return `<div class="log-row level-${esc(e.level || "info")}"><time>${esc(clock(e.atMs))}</time><span>${esc(e.message)}</span></div>`;
  }

  function renderWatch(s) {
    const g = Object.assign({}, EMPTY_GUARD, s.guard || {});
    const p = s.preview;
    const phase = g.phase || "idle";
    const panel = $("watchPanel");
    panel.className = `side-column phase-${phase}`;
    const ev = bidEvaluation(s);
    let word = "待命";
    let tone = "tone-neutral";
    let title = "尚未启用值守";
    let desc = "设置唯一标的与出价，核对资格后启用值守。平台把目标标为可出价时，才会自动提交。";
    let rows = [];
    let actions = "";
    let amountValue = amountBlock(`<span class="currency-small">¥</span>—`, true);

    if (phase === "idle") {
      if (p) rows.push(infoRow("目标标的", esc(p.title)));
      else rows.push(infoRow("目标标的", "未设置"));
      rows.push(infoRow("运行结果", "等待启用"));
      if (ev.kind === "ok") amountValue = amountBlock(`<span class="currency-small">¥</span>${fmtNumber(ev.cents)}`);
    } else if (phase === "waiting") {
      word = "值守中"; tone = "tone-info"; title = "等待目标可出价";
      desc = "只监测这一个标的。工作人员把它点开后立即提交，当前尚未发送任何出价。";
      amountValue = amountBlock(`<span class="currency-small">¥</span>${fmtNumber(g.bidAmountCents || 0)}`);
      rows.push(infoRow("目标标的", p ? esc(p.title) : "—"));
      rows.push(infoRow("当前场上", esc(progressText(s).replace("当前场上：", ""))));
      actions = `<button type="button" class="btn btn-secondary btn-block" data-watch-action="stop">${state.busy.stop ? "正在停止…" : "停止值守"}</button>`;
    } else if (phase === "submitting") {
      word = "正在提交"; tone = "tone-info"; title = "目标已开放，正在提交";
      desc = "平台已把目标设为可出价。现已进入提交阶段，无法取消，请等待平台返回。";
      amountValue = amountBlock(`<span class="currency-small">¥</span>${fmtNumber(g.bidAmountCents || 0)}`);
      rows.push(infoRow("目标标的", p ? esc(p.title) : "—"));
      rows.push(infoRow("提交次数", `第 ${esc(g.attempts || 1)} 次`));
      rows.push(infoRow("运行结果", "等待平台返回"));
      actions = `<button type="button" class="btn btn-primary btn-block" disabled>提交中，请稍候…</button>`;
    } else if (phase === "success") {
      word = "成功"; tone = "tone-success"; title = "平台已接受出价";
      desc = "自动值守已停止。这只表示出价被接受，最终成交结果以拍卖会为准。";
      amountValue = amountBlock(`<span class="currency-small">¥</span>${fmtNumber(g.bidAmountCents || 0)}`);
      rows.push(infoRow("目标标的", p ? esc(p.title) : "—"));
      const bidder = g.acceptedBidder || g.paddle || (p && p.eligibility && p.eligibility.paddle) || "—";
      rows.push(infoRow("竞买号", esc(bidder)));
      rows.push(infoRow("检测 → 接受", esc(duration(g.detectedToAcceptMs))));
      const record = g.verifiedInHistory ? "已核实" : "稍后核对";
      const recordTime = g.acceptedRecordTime ? `<span class="info-sub">${esc(g.acceptedRecordTime)}</span>` : "";
      rows.push(infoRow("出价记录", `<span>${record}</span>${recordTime}`));
      actions = `<button type="button" class="btn btn-primary btn-block" data-watch-action="exit">退出程序</button>`;
    } else if (phase === "failed") {
      word = "未完成"; tone = "tone-danger"; title = g.attempts > 0 ? "出价未被接受" : "未能参与本次竞价";
      desc = g.message || "本次值守未完成。";
      amountValue = amountBlock(`<span class="currency-small">¥</span>${fmtNumber(g.bidAmountCents || 0)}`);
      rows.push(infoRow("目标标的", p ? esc(p.title) : "—"));
      rows.push(infoRow("尝试次数", `${g.attempts || 0} 次`));
      rows.push(infoRow("后续处理", "已停止，未追价"));
      actions = `<button type="button" class="btn btn-secondary btn-block" data-watch-action="exit">退出程序</button>`;
    } else if (phase === "stopped") {
      word = "已停止"; tone = "tone-neutral"; title = "已停止值守";
      desc = "没有提交任何出价。可修改设置后重新启用。";
      amountValue = amountBlock(`<span class="currency-small">¥</span>${fmtNumber(g.bidAmountCents || 0)}`);
      rows.push(infoRow("目标标的", p ? esc(p.title) : "—"));
      rows.push(infoRow("运行结果", "已人工取消"));
      actions = `<button type="button" class="btn btn-secondary btn-block" data-watch-action="exit">退出程序</button>`;
    }

    const events = Array.isArray(g.events) ? g.events : [];
    const recent = events.slice(-4);
    const logBody = recent.length
      ? recent.map(logRow).join("")
      : `<div class="timeline-empty">运行记录会在这里按时间显示。</div>`;
    const count = recent.length ? `${recent.length} 条` : "暂无记录";

    panel.innerHTML = `
      <section class="card status-card">
        <div class="status-head">
          <span class="status-label">运行状态</span>
          <span class="status-word ${tone}"><i class="status-dot"></i>${esc(word)}</span>
        </div>
        <h2 class="status-title">${esc(title)}</h2>
        <p class="status-desc">${esc(desc)}</p>
        ${amountValue}
        <dl class="info-list">${rows.join("")}</dl>
        ${actions ? `<div class="status-actions">${actions}</div>` : ""}
      </section>
      <section class="card log-card">
        <div class="log-head"><h3>最近记录</h3><span class="log-count">${esc(count)}</span></div>
        <div class="log-columns"><span>时间</span><span>事件</span></div>
        <div class="timeline-scroll" id="timelineScroll">${logBody}</div>
      </section>
    `;
    const scroll = $("timelineScroll");
    if (scroll) scroll.scrollTop = scroll.scrollHeight;
  }

  // ── controls ─────────────────────────────────────────────
  function updateControls() {
    const s = current();
    const g = s.guard || EMPTY_GUARD;
    const phase = g.phase || "idle";
    const lock = phase === "waiting" || phase === "submitting" || phase === "success";
    const guardBusy = state.busy.start || state.busy.stop || state.busy.logout;
    const anyBusy = guardBusy || state.busy.login || state.busy.load || state.busy.logs;
    const logged = !!s.session;
    const p = s.preview;
    const ev = bidEvaluation(s);
    const eligible = !!(p && p.eligibility && p.eligibility.isEligible);

    $("accountInput").disabled = lock || anyBusy;
    $("passwordInput").disabled = lock || anyBusy;
    $("togglePassword").disabled = lock || anyBusy;
    $("loginBtn").disabled = state.busy.login || guardBusy || lock || !$("accountInput").value.trim() || !$("passwordInput").value;
    $("loginBtn").classList.toggle("is-busy", state.busy.login);
    $("loginBtnLabel").textContent = state.busy.login ? "正在登录…" : "登录";
    $("logoutBtn").disabled = state.busy.logout || state.busy.login || state.busy.start || state.busy.stop || state.busy.load || lock;
    $("logoutBtn").textContent = state.busy.logout ? "正在退出…" : "退出登录";

    $("targetInput").disabled = lock || anyBusy;
    $("loadTargetBtn").disabled = lock || anyBusy;
    $("loadTargetBtn").classList.toggle("is-busy", state.busy.load);
    $("loadTargetLabel").textContent = state.busy.load ? "正在读取…" : (p ? "更新标的" : "载入标的");

    $("bidInput").disabled = lock || state.busy.start || state.busy.stop || anyBusy;
    $("fillMinBtn").disabled = !p || lock || anyBusy;

    const canConfirm = logged && !!p && p.status === 1 && eligible && ev.kind === "ok" && !lock && !guardBusy;
    if (!canConfirm && state.confirmed) {
      state.confirmed = false;
      $("confirmCheck").checked = false;
    }
    $("confirmCheck").disabled = !canConfirm;
    $("confirmCheck").checked = state.confirmed;
    document.querySelector(".confirm-line").classList.toggle("is-disabled", !canConfirm);

    const canLive = logged && !!p && p.status === 1 && ev.kind === "ok" && eligible && state.confirmed && !lock && !guardBusy;
    $("startBtn").disabled = !canLive;
    $("startBtn").classList.toggle("is-busy", state.busy.start);
    $("startBtnLabel").textContent = state.busy.start ? "正在启动值守…" : "启用值守 · 自动出价";

    let reason = "";
    if (!logged) reason = "请先登录平台账号";
    else if (!p) reason = "请先载入唯一标的";
    else if (p.status !== 1) reason = "目标当前不是“未开始”，不能启用";
    else if (ev.kind !== "ok") reason = "请先填写并通过金额校验";
    else if (!eligible) reason = "报名资格尚未通过，不能启用";
    else if (!state.confirmed) reason = "请先勾选确认：唯一标的、唯一一口";
    $("startBtn").title = reason || "平台将目标改为可出价时自动提交这一口";
  }

  function render() {
    const s = current();
    renderHeader(s);
    renderAccount(s);
    renderTarget(s);
    renderBid(s);
    renderWatch(s);
    updateControls();
  }

  // ── modal ────────────────────────────────────────────────
  function closeModal() {
    if (state.busy.start) return;
    $("modalRoot").hidden = true;
    state.modalMode = null;
  }

  function noticeModal(title, body, buttonText) {
    state.modalMode = "notice";
    $("modalTitle").textContent = title;
    $("modalBody").innerHTML = `<p>${esc(body)}</p>`;
    $("modalActions").innerHTML = `<button type="button" class="modal-btn modal-primary" data-modal-cancel>${esc(buttonText || "知道了")}</button>`;
    $("modalRoot").hidden = false;
    const btn = $("modalActions").querySelector("button");
    if (btn) btn.focus();
  }

  function openStartModal() {
    const s = current();
    const p = s.preview;
    const ev = bidEvaluation(s);
    if (!p || ev.kind !== "ok") return;
    if (!s.session || !p.eligibility || !p.eligibility.isEligible || !state.confirmed || $("startBtn").disabled) return;
    state.modalMode = "live";
    $("modalTitle").textContent = "确认启用自动出价？";
    const commission = Math.round(ev.cents / 100);
    $("modalBody").innerHTML = `
      <p class="modal-lead">启用后，程序只在目标被平台设为可出价时自动提交这一口，不再弹窗确认。</p>
      <div class="modal-summary">
        <div class="modal-row"><span>目标标的</span><strong>${esc(p.title)}<span class="modal-sub">第 ${esc(p.seq)} / ${esc(p.totalLots)} 标 · ID ${esc(p.id)}</span></strong></div>
        <div class="modal-row"><span>预设出价</span><strong class="modal-amount">${fmtCny2(ev.cents)}</strong></div>
        <div class="modal-row"><span>触发条件</span><strong>平台把该标的设为可出价</strong></div>
        <div class="modal-row"><span>成功之后</span><strong>立即停止，不关注其他标的</strong></div>
      </div>
      <div class="modal-warning"><span class="warning-mark">!</span><span>这是真实报价，平台接受后不可撤回。若最终成交，另付约 1% 佣金（约 ${fmtCny(commission)}），成交后 2 日内付清；程序不保证最终成交。</span></div>
    `;
    $("modalActions").innerHTML = `
      <button type="button" class="modal-btn" data-modal-cancel>取消</button>
      <button type="button" class="modal-btn modal-primary" id="modalConfirm">确认启用自动出价</button>
    `;
    $("modalRoot").hidden = false;
    const confirm = $("modalConfirm");
    if (confirm) confirm.focus();
  }

  // ── actions ──────────────────────────────────────────────
  async function doLogin() {
    if (state.busy.login) return;
    const account = $("accountInput").value.trim();
    const password = $("passwordInput").value;
    if (!account) { showToast("请输入平台账号。", "error"); $("accountInput").focus(); return; }
    if (!password) { showToast("请输入登录密码。", "error"); $("passwordInput").focus(); return; }
    state.busy.login = true;
    updateControls();
    try {
      await invoke("login_account", { account, password });
      $("passwordInput").value = "";
      $("passwordInput").type = "password";
      $("togglePassword").textContent = "显示";
      state.confirmed = false;
      $("confirmCheck").checked = false;
    } catch (err) {
      showToast(shortError(err), "error");
    } finally {
      state.busy.login = false;
      render();
    }
  }

  async function doLogout() {
    if (state.busy.logout) return;
    state.busy.logout = true;
    state.confirmed = false;
    $("confirmCheck").checked = false;
    updateControls();
    try {
      await invoke("logout_account");
    } catch (err) {
      showToast(shortError(err), "error");
    } finally {
      state.busy.logout = false;
      render();
    }
  }

  async function doLoadTarget() {
    if (state.busy.load) return;
    const input = $("targetInput").value.trim();
    if (!input) { showToast("请粘贴拍品详情页链接，或输入标的 ID。", "error"); $("targetInput").focus(); return; }
    state.busy.load = true;
    updateControls();
    try {
      await invoke("load_target", { input });
      state.confirmed = false;
      $("confirmCheck").checked = false;
    } catch (err) {
      showToast(shortError(err), "error");
    } finally {
      state.busy.load = false;
      render();
    }
  }

  async function doStop() {
    if (state.busy.stop) return;
    state.busy.stop = true;
    updateControls();
    renderWatch(current());
    try {
      await invoke("stop_guard");
      state.confirmed = false;
      $("confirmCheck").checked = false;
    } catch (err) {
      showToast(shortError(err), "error");
    } finally {
      state.busy.stop = false;
      render();
    }
  }

  async function beginGuard() {
    if (state.busy.start) return;
    const s = current();
    if (!s.preview) return;
    state.busy.start = true;
    $("modalRoot").hidden = true;
    render();
    try {
      await invoke("start_guard", {
        request: { targetId: s.preview.id, bidAmount: $("bidInput").value.trim() },
      });
      state.confirmed = false;
      $("confirmCheck").checked = false;
      state.modalMode = null;
    } catch (err) {
      state.modalMode = null;
      showToast(shortError(err), "error");
    } finally {
      state.busy.start = false;
      render();
    }
  }

  async function doOpenLogs() {
    if (state.busy.logs) return;
    state.busy.logs = true;
    try {
      await invoke("open_log_folder");
    } catch (err) {
      showToast(shortError(err), "error");
    } finally {
      state.busy.logs = false;
    }
  }

  async function doQuit() {
    try { await invoke("quit_app"); } catch (err) { showToast(shortError(err), "error"); }
  }

  // ── wiring ───────────────────────────────────────────────
  function wire() {
    $("loginBtn").addEventListener("click", doLogin);
    $("logoutBtn").addEventListener("click", doLogout);
    $("togglePassword").addEventListener("click", () => {
      const input = $("passwordInput");
      input.type = input.type === "password" ? "text" : "password";
      $("togglePassword").textContent = input.type === "password" ? "显示" : "隐藏";
    });
    ["accountInput", "passwordInput"].forEach((id) => {
      $(id).addEventListener("input", updateControls);
      $(id).addEventListener("keydown", (e) => { if (e.key === "Enter") doLogin(); });
    });
    $("loadTargetBtn").addEventListener("click", doLoadTarget);
    $("targetInput").addEventListener("keydown", (e) => { if (e.key === "Enter") doLoadTarget(); });
    $("bidInput").addEventListener("input", () => {
      state.confirmed = false;
      $("confirmCheck").checked = false;
      renderBid(current());
      renderWatch(current());
      updateControls();
    });
    $("bidInput").addEventListener("keydown", (e) => { if (e.key === "Enter" && !$("startBtn").disabled) openStartModal(); });
    $("confirmCheck").addEventListener("change", (e) => {
      state.confirmed = !!e.target.checked;
      updateControls();
    });
    $("fillMinBtn").addEventListener("click", () => {
      const p = current().preview;
      if (!p) return;
      $("bidInput").value = centsForInput(p.startPriceCents + p.incrementCents);
      state.confirmed = false;
      $("confirmCheck").checked = false;
      renderBid(current());
      renderWatch(current());
      updateControls();
      $("bidInput").focus();
      $("bidInput").select();
    });
    $("startBtn").addEventListener("click", openStartModal);
    $("openLogsFooter").addEventListener("click", doOpenLogs);
    $("watchPanel").addEventListener("click", (e) => {
      const btn = e.target.closest("[data-watch-action]");
      if (!btn || btn.disabled) return;
      const action = btn.getAttribute("data-watch-action");
      if (action === "stop") doStop();
      else if (action === "exit") doQuit();
      else if (action === "logs") doOpenLogs();
    });
    $("modalRoot").addEventListener("click", (e) => {
      if (e.target.closest("[data-modal-cancel]")) {
        if (!state.busy.start) closeModal();
        return;
      }
      if (e.target.closest("#modalConfirm")) {
        if (state.modalMode === "live") beginGuard();
        else closeModal();
      }
    });
    document.addEventListener("keydown", (e) => {
      if (e.key === "Escape" && !$("modalRoot").hidden && !state.busy.start) closeModal();
    });
  }

  async function bootstrap() {
    wire();
    render();
    if (!invoke || !listen) {
      showToast("Tauri IPC 不可用，请从桌面程序启动。", "error");
      return;
    }
    try {
      await Promise.all([
        listen("snapshot-changed", (event) => {
          state.snap = event.payload;
          render();
        }),
        listen("guard-close-blocked", (event) => {
          noticeModal("值守仍在进行", event.payload || "请先停止值守，或等待平台返回结果。", "继续值守");
        }),
      ]);
      state.snap = await invoke("get_snapshot");
      render();
    } catch (err) {
      showToast(`程序初始化失败：${shortError(err)}`, "error");
    }
  }

  window.addEventListener("DOMContentLoaded", bootstrap);
})();
