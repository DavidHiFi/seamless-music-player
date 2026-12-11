// rice-caret.js: the house typing caret for any web page or Electron window.
// Owner order 2026-12-11. Rule: skills/rice/references/style.md, "Typing caret".
// Blue #89b4fa (top) to mauve #cba6f7 (bottom) bar, 2px, rounded, calm blink, and a gap
// (default 3px) between the caret and the first letter, last letter or placeholder.
// Works on <input> (text, search, url, email, tel, password), <textarea> and contenteditable.
// The native caret is hidden only while the drawn one is showing, so any failure falls back
// to the real caret (which is also coloured #89b4fa).
//
// Use: a script tag pointing at rice-caret.js, or paste it into an Electron preload / local-ui file.
// Change a setting at any time: window.riceCaret.set({ gap: 4, width: 2, blink: true })
// Reset: window.riceCaret.reset(). Settings persist in localStorage under "riceCaret".
(() => {
	if (window.riceCaret) return;
	const DEFAULTS = {
		on: true,            // false: native caret, still coloured with the fallback
		top: '#89b4fa',
		bottom: '#cba6f7',
		gradient: true,      // false: solid `top` colour
		width: 2,            // 1 to 4 px
		gap: 3,              // 2 to 4 px
		blink: true,
		blinkMs: 1150,
		heightEm: 1.3,
		selector: 'input:not([type=checkbox]):not([type=radio]):not([type=range]):not([type=color]):not([type=file]):not([type=button]):not([type=submit]):not([type=reset]):not([type=image]):not([type=hidden]), textarea, [contenteditable=""], [contenteditable="true"], [contenteditable="plaintext-only"]',
	};
	let S = Object.assign({}, DEFAULTS);
	try { Object.assign(S, JSON.parse(localStorage.getItem('riceCaret') || '{}')); } catch (e) {}
	const clamp = (v, a, b) => Math.min(b, Math.max(a, Number(v) || a));
	const ON = 'rc-on';
	const style = document.createElement('style');
	const css = () => `
:is(${S.selector}) { caret-color: ${S.top}; }
:is(${S.selector}).${ON} { caret-color: transparent !important; }
@keyframes rc-fade { 0%, 18% { opacity: 1 } 50%, 68% { opacity: 0 } 100% { opacity: 1 } }
#rc-caret { position: fixed; z-index: 2147483000; pointer-events: none; display: none; inset: auto; margin: 0; padding: 0; border: 0; overflow: visible;
	width: ${clamp(S.width, 1, 4)}px; border-radius: ${clamp(S.width, 1, 4) / 2}px;
	background: ${S.gradient ? `linear-gradient(180deg, ${S.top}, ${S.bottom})` : S.top};
	${S.blink ? `animation: rc-fade ${S.blinkMs}ms ease-in-out infinite;` : ''} }`;
	style.textContent = css();
	(document.head || document.documentElement).appendChild(style);
	const caret = document.createElement('div');
	caret.id = 'rc-caret';
	caret.setAttribute('popover', 'manual');
	(document.body || document.documentElement).appendChild(caret);

	let lastEl = null, lastKey = '', shown = false, queued = false;
	// A box inside a modal <dialog> or an open popover sits in the browser's top layer, above every z-index.
	// The caret then joins the top layer too (as a manual popover), raised each time the focus moves in.
	let layerEl = null;
	const layerOf = (el) => { try { return el.closest('dialog:modal, [popover]:popover-open'); } catch (e) { return null; } };
	const layerOff = () => { layerEl = null; try { if (caret.matches(':popover-open')) caret.hidePopover(); } catch (e) {} };
	const layerOn = (el) => {
		const l = layerOf(el);
		if (!l) { if (layerEl) layerOff(); return; }
		let open = false; try { open = caret.matches(':popover-open'); } catch (e) {}
		if (l === layerEl && open) return;
		layerEl = l;
		try { if (open) caret.hidePopover(); caret.showPopover(); } catch (e) {}
	};
	const hide = () => {
		if (!shown && !lastEl) return;
		shown = false; caret.style.display = 'none'; layerOff();
		if (lastEl) lastEl.classList.remove(ON);
		lastEl = null; lastKey = '';
	};
	const canvas = document.createElement('canvas').getContext('2d');
	const W = () => clamp(S.width, 1, 4), G = () => clamp(S.gap, 2, 4);

	function draw(el, left, top, h) {
		const key = `${Math.round(left * 4)}:${Math.round(top * 4)}:${Math.round(h * 4)}`;
		if (key !== lastKey) {
			caret.style.left = `${left}px`; caret.style.top = `${top}px`; caret.style.height = `${h}px`;
			if (S.blink) { caret.style.animation = 'none'; void caret.offsetWidth; caret.style.animation = ''; }
			lastKey = key;
		}
		if (!shown) { shown = true; caret.style.display = 'block'; }
		layerOn(el);
		if (lastEl && lastEl !== el) lastEl.classList.remove(ON);
		if (!el.classList.contains(ON)) el.classList.add(ON);
		lastEl = el;
	}

	// <input> and <textarea>: measure the text before the caret on a mirror of the box.
	function updateField(el) {
		if (el.selectionStart === null || el.selectionStart !== el.selectionEnd || el.disabled || el.readOnly) return hide();
		const cs = getComputedStyle(el), r = el.getBoundingClientRect();
		const w = W(), g = G();
		const ls = parseFloat(cs.letterSpacing) || 0;
		const fs = parseFloat(cs.fontSize) || 14;
		const bl = parseFloat(cs.borderLeftWidth) || 0, bt = parseFloat(cs.borderTopWidth) || 0;
		const pl = parseFloat(cs.paddingLeft) || 0, pt = parseFloat(cs.paddingTop) || 0;
		// Password boxes draw one bullet (U+2022) per letter; measure that, not the real text.
		const tf = cs.textTransform;
		let v = el.value;
		if (el.type === 'password') v = '•'.repeat(v.length);
		else if (tf === 'uppercase') v = v.toUpperCase();
		else if (tf === 'lowercase') v = v.toLowerCase();
		const at = el.selectionStart;
		let x, top;
		const h = Math.round(fs * S.heightEm);
		if (el.tagName === 'TEXTAREA') {
			const m = document.createElement('div');
			const props = ['fontFamily', 'fontSize', 'fontWeight', 'fontStyle', 'letterSpacing', 'lineHeight', 'textTransform', 'wordSpacing', 'textIndent', 'tabSize', 'whiteSpace', 'wordWrap', 'overflowWrap', 'paddingTop', 'paddingRight', 'paddingBottom', 'paddingLeft', 'borderTopWidth', 'borderRightWidth', 'borderBottomWidth', 'borderLeftWidth', 'boxSizing', 'direction'];
			props.forEach(p => { m.style[p] = cs[p]; });
			m.style.borderStyle = 'solid'; m.style.borderColor = 'transparent';
			m.style.position = 'fixed'; m.style.visibility = 'hidden'; m.style.left = '-9999px'; m.style.top = '0';
			m.style.width = `${el.clientWidth + bl + (parseFloat(cs.borderRightWidth) || 0)}px`;
			m.style.whiteSpace = 'pre-wrap';
			m.textContent = v.slice(0, at);
			const mark = document.createElement('span'); mark.textContent = '​'; m.appendChild(mark);
			document.body.appendChild(m);
			const mr = mark.getBoundingClientRect(), br = m.getBoundingClientRect();
			x = r.left + bl + pl + (mr.left - br.left - bl - pl) - el.scrollLeft;
			const lineTop = r.top + bt + pt + (mr.top - br.top - bt - pt) - el.scrollTop;
			const lh = mr.height || fs * 1.2;
			top = lineTop + (lh - h) / 2;
			m.remove();
		} else {
			canvas.font = `${cs.fontStyle} ${cs.fontWeight} ${cs.fontSize} ${cs.fontFamily}`;
			// text-align centre / end: the text (or the placeholder when empty) sits inside the box
			const pr = parseFloat(cs.paddingRight) || 0;
			const avail = el.clientWidth - pl - pr;
			const shownText = v || el.placeholder || '';
			const total = canvas.measureText(shownText).width + ls * shownText.length;
			let off = 0;
			if (el.scrollWidth <= el.clientWidth + 1 && total < avail) {
				const ta = cs.textAlign;
				if (ta === 'center') off = (avail - total) / 2;
				else if (ta === 'right' || ta === 'end') off = avail - total;
			}
			x = r.left + bl + pl + off - el.scrollLeft + canvas.measureText(v.slice(0, at)).width + ls * at;
			const innerTop = r.top + bt + pt;
			const innerH = r.height - bt - (parseFloat(cs.borderBottomWidth) || 0) - pt - (parseFloat(cs.paddingBottom) || 0);
			top = innerTop + (innerH - h) / 2;
		}
		const prev = at > 0 ? v[at - 1] : null, next = at < v.length ? v[at] : null;
		const sp = ch => Math.max(0, Math.min(g, (canvas.measureText(ch).width + ls - w) / 2));
		let left = !prev ? x - g - w                         // start of the box or line: sits left of the first letter or placeholder
			: /\s/.test(prev) ? x - sp(prev) - w             // after a space: centre in the space
			: next && !/\s/.test(next) ? x - w / 2           // inside a word: on the boundary
			: next ? x + sp(next)
			: x + g;                                         // after the last letter
		const box = r;
		// text flush against the right padding edge: keep the caret inside the border instead of dropping to the native one
		const br = parseFloat(cs.borderRightWidth) || 0;
		if (el.tagName !== 'TEXTAREA' && left + w > box.right - br && left < box.right) left = box.right - br - w;
		// Boxes with no left padding (the wrapper pads them): the caret at the start sits just outside the box, in the wrapper's padding.
		// Hide only when the text itself has scrolled out of the box.
		if (left < box.left && !(x >= box.left && left > box.left - g - w - 1)) return hide();
		if (left + w > box.right || top + h < box.top || top > box.bottom) return hide();
		const hit = document.elementFromPoint(left + w / 2, top + h / 2);
		if (hit && hit !== caret && hit !== el && !hit.contains(el) && !el.contains(hit)) return hide();
		draw(el, left, top, h);
	}

	// contenteditable: read the caret rect from the selection.
	function updateEditable(ed) {
		const sel = getSelection();
		if (!sel.rangeCount || !sel.isCollapsed || !ed.contains(sel.focusNode)) return hide();
		const range = sel.getRangeAt(0);
		const rs = range.getClientRects();
		let rect = rs.length ? rs[rs.length - 1] : null;
		if (!rect || !rect.height) {
			const n = sel.focusNode, el = n.nodeType === 1 ? n : n.parentElement;
			const er = el.getBoundingClientRect(), cs = getComputedStyle(el);
			const ctop = (parseFloat(cs.borderTopWidth) || 0) + (parseFloat(cs.paddingTop) || 0);
			const lh = parseFloat(cs.lineHeight) || parseFloat(cs.fontSize) * 1.2;
			rect = { left: er.left + (parseFloat(cs.borderLeftWidth) || 0) + (parseFloat(cs.paddingLeft) || 0), top: er.top + ctop, height: lh };
		}
		const fs = parseFloat(getComputedStyle(ed).fontSize) || 14, w = W(), g = G();
		const h = Math.min(rect.height, Math.round(fs * S.heightEm));
		const top = rect.top + (rect.height - h) / 2;
		const node = sel.focusNode, off = sel.focusOffset;
		const prevCh = node.nodeType === 3 && off > 0 ? node.data[off - 1] : null;
		const nextCh = node.nodeType === 3 && off < node.data.length ? node.data[off] : null;
		const atStart = node.nodeType !== 3 || off === 0;
		const left = atStart || (prevCh && /\s/.test(prevCh)) ? rect.left - g - w
			: nextCh && !/\s/.test(nextCh) ? rect.left - w / 2
			: rect.left + g;
		const er = ed.getBoundingClientRect();
		if (top + h < er.top || top > er.bottom) return hide();
		draw(ed, left, top, h);
	}

	function update() {
		queued = false;
		if (!S.on || !document.hasFocus()) return hide();
		const act = document.activeElement;
		if (!act || !act.matches) return hide();
		if (act.matches('input, textarea') && act.matches(S.selector)) return updateField(act);
		const ed = act.closest && act.closest('[contenteditable]:not([contenteditable=false])');
		if (ed && ed.matches(S.selector)) return updateEditable(ed);
		hide();
	}
	const queue = () => { if (!queued) { queued = true; requestAnimationFrame(update); } };
	for (const ev of ['selectionchange', 'focusin', 'focusout', 'input', 'keydown', 'keyup', 'pointerup', 'compositionupdate'])
		document.addEventListener(ev, queue, true);
	window.addEventListener('scroll', () => { if (shown) queue(); }, { capture: true, passive: true });
	window.addEventListener('resize', queue);
	window.addEventListener('blur', queue);
	window.addEventListener('focus', queue);

	window.riceCaret = {
		get: () => Object.assign({}, S),
		set(o) {
			Object.assign(S, o || {});
			S.width = clamp(S.width, 1, 4); S.gap = clamp(S.gap, 2, 4);
			try { localStorage.setItem('riceCaret', JSON.stringify(S)); } catch (e) {}
			style.textContent = css(); lastKey = ''; queue();
		},
		reset() { try { localStorage.removeItem('riceCaret'); } catch (e) {} S = Object.assign({}, DEFAULTS); style.textContent = css(); lastKey = ''; queue(); },
	};
	queue();
})();
