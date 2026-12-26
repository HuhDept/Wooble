((darkMode, russian) => {
  if (!document.body) return;
  const ROOT_ID = '__wooble_reader_root';
  const STYLE_ID = '__wooble_reader_style';
  const ROOT_MARKER = 'data-wooble-reader-root';
  const STYLE_MARKER = 'data-wooble-reader-style';

  const existing = Array.from(document.body.children).find(
    (el) => el.id === ROOT_ID && el.getAttribute(ROOT_MARKER) === '1'
  );
  if (existing) {
    const prevScroll = Number(existing.getAttribute('data-prev-scroll'));
    existing.remove();
    const st = document.querySelector(`style#${STYLE_ID}[${STYLE_MARKER}="1"]`);
    if (st) st.remove();
    document.documentElement.classList.remove('__wooble_reader_active');
    if (Number.isFinite(prevScroll)) {
      window.scrollTo(0, prevScroll);
    }
    return;
  }

  const defaultTheme = darkMode ? 'dark' : 'light';
  const tr = (ru, en) => (russian ? ru : en);
  const prevScroll = window.scrollY || 0;

  const NOISE_RE = /(nav|menu|sidebar|footer|header|comment|cookie|consent|banner|popup|modal|advert|ad-|ads-|promo|share|social|related|recommend|subscribe|newsletter|breadcrumb|pagination|toc)/i;
  const GOOD_RE = /(article|content|post|entry|story|main|body|text|markdown|prose|wiki)/i;

  function scoreElement(el) {
    if (!el || el.nodeType !== 1) return -1;
    const tag = el.tagName;
    if (['SCRIPT', 'STYLE', 'NOSCRIPT', 'NAV', 'HEADER', 'FOOTER', 'ASIDE', 'FORM', 'IFRAME'].includes(tag)) {
      return -1;
    }
    const hint = (el.className || '') + ' ' + (el.id || '');
    const text = (el.innerText || el.textContent || '').trim();
    if (text.length < 180) return -1;
    let score = 0;
    const paras = el.querySelectorAll('p, pre, blockquote, li');
    for (let i = 0; i < paras.length; i++) {
      const len = (paras[i].textContent || '').trim().length;
      if (len >= 40) score += Math.min(len, 400);
    }
    if (score === 0) score = Math.min(text.length, 1500) * 0.4;
    if (tag === 'ARTICLE') score *= 1.6;
    else if (tag === 'MAIN' || el.getAttribute('role') === 'main') score *= 1.4;
    if (GOOD_RE.test(hint)) score *= 1.25;
    if (NOISE_RE.test(hint)) score *= 0.35;

    let linkText = 0;
    const links = el.querySelectorAll('a');
    for (let i = 0; i < links.length; i++) {
      linkText += (links[i].textContent || '').length;
    }
    const linkDensity = linkText / Math.max(text.length, 1);
    score *= Math.max(0.1, 1 - linkDensity * 0.9);
    return score;
  }

  let best = document.querySelector('#mw-content-text') ||
             document.querySelector('article') ||
             document.querySelector('main') ||
             document.querySelector('[role="main"]');
  let bestScore = best ? scoreElement(best) : -1;

  const candidates = document.querySelectorAll('article, main, section, div');
  const limit = Math.min(candidates.length, 400);
  for (let i = 0; i < limit; i++) {
    const el = candidates[i];
    const s = scoreElement(el);
    if (s > bestScore) {
      bestScore = s;
      best = el;
    }
  }
  if (!best) best = document.body;

  let clone;
  if (best === document.body) {
    clone = document.createElement('div');
    for (const child of Array.from(document.body.childNodes)) {
      if (child.nodeType === 1 && child.id === ROOT_ID) continue;
      clone.appendChild(child.cloneNode(true));
    }
  } else {
    clone = best.cloneNode(true);
  }

  const stripSelector = [
    'script', 'style', 'noscript', 'iframe', 'form', 'nav', 'aside', 'footer',
    'button', 'input', 'select', 'textarea', 'svg', 'object', 'embed',
    'meta', 'link', 'base', 'template',
    '[role="navigation"]', '[role="banner"]', '[role="complementary"]', '[aria-hidden="true"]',
    '.share', '.social', '.comments', '.related', '.advertisement', '.ad', '.ads'
  ].join(',');
  clone.querySelectorAll(stripSelector).forEach((n) => n.remove());

  const h1 = clone.querySelector('h1') || document.querySelector('h1');
  const titleText = (h1 && h1.textContent && h1.textContent.trim().length > 3)
    ? h1.textContent.trim()
    : (document.title || location.hostname || 'Reader View');
  if (h1 && clone.contains(h1)) {
    h1.remove();
  }

  function safeUrl(raw, allowDataImage) {
    if (!raw) return null;
    const trimmed = String(raw).trim();
    if (!trimmed) return null;
    if (allowDataImage && /^data:image\/(png|jpeg|jpg|gif|webp);base64,[a-z0-9+/=\s]+$/i.test(trimmed)) {
      return trimmed;
    }
    try {
      const parsed = new URL(trimmed, location.href);
      if (parsed.protocol === 'http:' || parsed.protocol === 'https:') {
        return parsed.href;
      }
    } catch (_) {}
    return null;
  }

  function sanitizeNode(node) {
    for (const attr of Array.from(node.attributes)) {
      const lower = attr.name.toLowerCase();
      if (
        lower.startsWith('on') ||
        lower === 'id' ||
        lower === 'style' ||
        lower === 'class' ||
        lower === 'width' ||
        lower === 'height' ||
        lower === 'srcdoc' ||
        lower === 'formaction'
      ) {
        node.removeAttribute(attr.name);
        continue;
      }
      if (lower === 'href' || lower === 'action' || lower === 'xlink:href') {
        const cleaned = safeUrl(attr.value, false);
        if (cleaned) node.setAttribute(attr.name, cleaned);
        else node.removeAttribute(attr.name);
        continue;
      }
      if (lower === 'src') {
        const cleaned = safeUrl(attr.value, node.tagName === 'IMG');
        if (cleaned) node.setAttribute('src', cleaned);
        else node.removeAttribute('src');
        continue;
      }
      if (lower === 'srcset') {
        const kept = attr.value
          .split(',')
          .map((part) => {
            const tokens = part.trim().split(/\s+/);
            const cleaned = safeUrl(tokens[0], false);
            return cleaned ? [cleaned, ...tokens.slice(1)].join(' ') : null;
          })
          .filter(Boolean);
        if (kept.length) node.setAttribute('srcset', kept.join(', '));
        else node.removeAttribute('srcset');
      }
    }
    if (node.tagName === 'IMG') {
      const lazy = node.getAttribute('data-src') || node.getAttribute('data-original');
      if (lazy && !node.getAttribute('src')) {
        const resolved = safeUrl(lazy, false);
        if (resolved) {
          node.setAttribute('src', resolved);
        }
      }
    }
  }

  sanitizeNode(clone);
  clone.querySelectorAll('*').forEach(sanitizeNode);

  const plainWords = (clone.textContent || '').trim().split(/\s+/).filter(Boolean).length;
  const readMins = Math.max(1, Math.round(plainWords / 220));

  const style = document.createElement('style');
  style.id = STYLE_ID;
  style.setAttribute(STYLE_MARKER, '1');
  style.textContent = `
    html.__wooble_reader_active, html.__wooble_reader_active body {
      margin: 0 !important;
      padding: 0 !important;
      overflow-x: hidden !important;
      background: var(--wr-bg, #12151d) !important;
    }
    html.__wooble_reader_active > body > :not(#${ROOT_ID}) {
      display: none !important;
    }
    #${ROOT_ID} {
      --wr-bg: #12151d;
      --wr-surface: #1b202c;
      --wr-fg: #e6ebf5;
      --wr-muted: #939eb5;
      --wr-accent: #7494ff;
      --wr-border: #2a3142;
      --wr-size: 19px;
      min-height: 100vh;
      background: var(--wr-bg);
      color: var(--wr-fg);
      font-family: Georgia, 'Cambria', 'Segoe UI', system-ui, serif;
      font-size: var(--wr-size);
      line-height: 1.75;
      box-sizing: border-box;
      padding: 20px 24px 96px;
    }
    #${ROOT_ID}[data-theme="light"] {
      --wr-bg: #fbfbfd;
      --wr-surface: #f1f3f8;
      --wr-fg: #1d222c;
      --wr-muted: #5a6478;
      --wr-accent: #2f5be8;
      --wr-border: #dcdfe8;
    }
    #${ROOT_ID}[data-theme="sepia"] {
      --wr-bg: #f6efe0;
      --wr-surface: #ece2cc;
      --wr-fg: #2f2618;
      --wr-muted: #70604a;
      --wr-accent: #9a4f1b;
      --wr-border: #d8cab0;
    }
    #${ROOT_ID} .wr-bar {
      position: sticky;
      top: 12px;
      z-index: 9999;
      max-width: 740px;
      margin: 0 auto 28px;
      padding: 8px 14px;
      background: var(--wr-surface);
      border: 1px solid var(--wr-border);
      border-radius: 10px;
      display: flex;
      align-items: center;
      justify-content: space-between;
      gap: 10px;
      font-family: 'Segoe UI', system-ui, sans-serif;
      font-size: 13px;
    }
    #${ROOT_ID} .wr-bar-group {
      display: flex;
      align-items: center;
      gap: 6px;
    }
    #${ROOT_ID} .wr-btn {
      background: transparent;
      color: var(--wr-fg);
      border: 1px solid var(--wr-border);
      border-radius: 6px;
      padding: 4px 10px;
      cursor: pointer;
      font-size: 12px;
      font-family: inherit;
    }
    #${ROOT_ID} .wr-btn:hover {
      border-color: var(--wr-accent);
      color: var(--wr-accent);
    }
    #${ROOT_ID} .wr-article {
      max-width: 720px;
      margin: 0 auto;
    }
    #${ROOT_ID} .wr-title {
      font-family: 'Segoe UI', system-ui, sans-serif;
      font-size: 1.85em;
      line-height: 1.25;
      margin: 0 0 10px;
      color: var(--wr-fg);
    }
    #${ROOT_ID} .wr-meta {
      font-family: 'Segoe UI', system-ui, sans-serif;
      font-size: 13px;
      color: var(--wr-muted);
      margin-bottom: 26px;
      padding-bottom: 14px;
      border-bottom: 1px solid var(--wr-border);
    }
    #${ROOT_ID} .wr-body a { color: var(--wr-accent); text-decoration: underline; }
    #${ROOT_ID} .wr-body img { max-width: 100%; height: auto; border-radius: 6px; margin: 16px 0; display: block; }
    #${ROOT_ID} .wr-body h1, #${ROOT_ID} .wr-body h2, #${ROOT_ID} .wr-body h3 {
      font-family: 'Segoe UI', system-ui, sans-serif;
      line-height: 1.3;
      margin-top: 1.6em;
      color: var(--wr-fg);
    }
    #${ROOT_ID} .wr-body blockquote {
      margin: 20px 0;
      padding: 8px 18px;
      border-left: 3px solid var(--wr-accent);
      color: var(--wr-muted);
      background: var(--wr-surface);
      border-radius: 0 6px 6px 0;
    }
    #${ROOT_ID} .wr-body pre, #${ROOT_ID} .wr-body code {
      font-family: Consolas, 'Cascadia Mono', monospace;
      font-size: 0.85em;
      background: var(--wr-surface);
      border-radius: 4px;
    }
    #${ROOT_ID} .wr-body pre {
      padding: 14px 16px;
      overflow-x: auto;
      border: 1px solid var(--wr-border);
    }
    #${ROOT_ID} .wr-body code { padding: 2px 5px; }
    #${ROOT_ID} .wr-body pre code { padding: 0; background: transparent; }
    #${ROOT_ID} .wr-body table { width: 100%; border-collapse: collapse; margin: 18px 0; font-size: 0.9em; }
    #${ROOT_ID} .wr-body th, #${ROOT_ID} .wr-body td { border: 1px solid var(--wr-border); padding: 8px 10px; text-align: left; }
  `;

  const root = document.createElement('div');
  root.id = ROOT_ID;
  root.setAttribute(ROOT_MARKER, '1');
  root.setAttribute('data-prev-scroll', String(prevScroll));
  root.setAttribute('data-theme', defaultTheme);

  let fontSize = 19;
  const bar = document.createElement('div');
  bar.className = 'wr-bar';

  const left = document.createElement('div');
  left.className = 'wr-bar-group';
  const badge = document.createElement('strong');
  badge.textContent = 'Wooble Reader';
  left.appendChild(badge);

  const controls = document.createElement('div');
  controls.className = 'wr-bar-group';

  const mkBtn = (label, onClick) => {
    const b = document.createElement('button');
    b.type = 'button';
    b.className = 'wr-btn';
    b.textContent = label;
    b.addEventListener('click', onClick);
    return b;
  };

  controls.appendChild(mkBtn('A-', () => {
    fontSize = Math.max(14, fontSize - 2);
    root.style.setProperty('--wr-size', fontSize + 'px');
  }));
  controls.appendChild(mkBtn('A+', () => {
    fontSize = Math.min(28, fontSize + 2);
    root.style.setProperty('--wr-size', fontSize + 'px');
  }));
  controls.appendChild(mkBtn(tr('Тёмная', 'Dark'), () => root.setAttribute('data-theme', 'dark')));
  controls.appendChild(mkBtn(tr('Сепия', 'Sepia'), () => root.setAttribute('data-theme', 'sepia')));
  controls.appendChild(mkBtn(tr('Светлая', 'Light'), () => root.setAttribute('data-theme', 'light')));
  controls.appendChild(mkBtn(tr('Закрыть', 'Exit Reader'), () => {
    root.remove();
    style.remove();
    document.documentElement.classList.remove('__wooble_reader_active');
    if (Number.isFinite(prevScroll)) {
      window.scrollTo(0, prevScroll);
    }
  }));

  bar.appendChild(left);
  bar.appendChild(controls);

  const article = document.createElement('article');
  article.className = 'wr-article';

  const titleEl = document.createElement('h1');
  titleEl.className = 'wr-title';
  titleEl.textContent = titleText;

  const metaEl = document.createElement('div');
  metaEl.className = 'wr-meta';
  metaEl.textContent = (location.hostname || tr('Страница', 'Page')) + ' · ' + readMins + tr(' мин чтения · Alt+R: выход', ' min read · Alt+R to exit');

  const bodyWrap = document.createElement('div');
  bodyWrap.className = 'wr-body';
  bodyWrap.appendChild(clone);

  article.appendChild(titleEl);
  article.appendChild(metaEl);
  article.appendChild(bodyWrap);

  root.appendChild(bar);
  root.appendChild(article);

  (document.head || document.documentElement).appendChild(style);
  document.documentElement.classList.add('__wooble_reader_active');
  document.body.appendChild(root);
  window.scrollTo(0, 0);
})
