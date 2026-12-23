(function (data) {
  // Type into a field the way a real keystroke would: execCommand('insertText') fires a
  // native beforeinput/input that React's controlled inputs accept and keep (setting
  // .value directly often gets wiped on the next React render). Falls back to the setter.
  const setInput = (el, v) => {
    if (!el || el.value === v) return;
    el.focus();
    let ok = false;
    if (document.activeElement === el) { // only type when focus really landed on el,
      try { document.execCommand('selectAll', false, null); } catch (e) { } // else insertText
      try { ok = document.execCommand('insertText', false, v); } catch (e) { } // hits the wrong field
    }
    if (!ok || el.value !== v) {
      const last = el.value;
      const proto = el.tagName === 'TEXTAREA' ? HTMLTextAreaElement.prototype : HTMLInputElement.prototype;
      Object.getOwnPropertyDescriptor(proto, 'value').set.call(el, v);
      if (el._valueTracker) el._valueTracker.setValue(last);
      el.dispatchEvent(new Event('input', { bubbles: true }));
      el.dispatchEvent(new Event('change', { bubbles: true }));
    }
  };
  const visible = el => el && el.offsetParent !== null && !el.disabled;
  // A field is "settled" once it has held the right value for ~1s, so we submit only after
  // React has committed it — not in the same instant we type it.
  const settled = (el, key, target) => {
    if (!el || el.value !== target) { window[key] = 0; return false; }
    if (!window[key]) window[key] = Date.now();
    return Date.now() - window[key] > 1000;
  };

  // ----- Birthday: three <select>s. Identify by label/id, else by option count. -----
  const selects = [...document.querySelectorAll('select')].filter(visible);
  const pick = (kind) => {
    const by = selects.find(s => new RegExp(kind, 'i').test(
      (s.id||'') + ' ' + (s.name||'') + ' ' + (s.getAttribute('aria-label')||'')));
    if (by) return by;
    if (kind === 'month') return selects.find(s => s.options.length >= 12 && s.options.length <= 13);
    if (kind === 'day')   return selects.find(s => s.options.length >= 28 && s.options.length <= 32);
    if (kind === 'year')  return selects.find(s => s.options.length > 32);
    return null;
  };
  const setSelect = (sel, wanted) => {
    if (!sel) return;
    const opts = [...sel.options];
    const want = String(wanted);
    let o = opts.find(o => o.value === want || o.text.trim() === want ||
                           parseInt(o.value, 10) === wanted || parseInt(o.text, 10) === wanted);
    if (!o && typeof wanted === 'string')   // month name → match first 3 letters
      o = opts.find(o => o.text.trim().toLowerCase().startsWith(wanted.slice(0,3).toLowerCase()));
    if (o) { sel.value = o.value; sel.dispatchEvent(new Event('change', { bubbles: true })); }
  };
  setSelect(pick('month'), data.monthName);
  setSelect(pick('day'), data.day);
  setSelect(pick('year'), data.year);

  // ----- Username / password -----
  const user = document.querySelector('#signup-username, input[name="signupUsername"]') ||
    [...document.querySelectorAll('input')].find(i => visible(i) &&
      i.type !== 'password' && /user|name/i.test((i.placeholder||'')+(i.name||'')+(i.id||'')+(i.getAttribute('aria-label')||'')));
  // Must be VISIBLE — a hidden #signup-password on the first step would otherwise make us
  // try to type the password before the real password step, landing it in the username box.
  const pass = [...document.querySelectorAll('#signup-password, input[name="signupPassword"], input[type=password]')].find(visible);
  // Fill one field per tick, and hold the password back ~2s after its field appears:
  // typing it the instant the step switches lands the first characters in the username
  // field, which is still focused. The pause lets the step render and focus move.
  if (pass && !window.__amPassSeen) window.__amPassSeen = Date.now();
  const passReady = pass && (Date.now() - window.__amPassSeen > 2000);
  if (passReady) setInput(pass, data.password);
  else setInput(user, data.username);

  // ----- Gender (optional); click at most once. -----
  if (!window.__amGender) {
    const genderBtn = [...document.querySelectorAll('button, [role=button], label')]
      .find(b => visible(b) && new RegExp('^\\s*'+data.gender+'\\s*$', 'i').test(b.textContent||''));
    if (genderBtn) { genderBtn.click(); window.__amGender = true; }
  }

  // ----- A CAPTCHA on screen means it's the user's turn: don't touch the submit button. -----
  // Arkose creates a 0x0 / hidden background iframe on initial page load for passive telemetry.
  // We must only pause and wait for the user if the challenge is ACTUALLY visible on screen.
  const isVisibleCaptcha = (el) => {
    if (!el) return false;
    const rect = el.getBoundingClientRect();
    if (rect.width < 100 || rect.height < 100) return false;
    if (rect.bottom < 0 || rect.right < 0 || rect.top > window.innerHeight || rect.left > window.innerWidth) return false;
    const style = window.getComputedStyle(el);
    if (style.display === 'none' || style.visibility === 'hidden' || style.opacity === '0') return false;
    return true;
  };
  const captchaCandidates = [
    ...document.querySelectorAll('iframe[src*="arkose"], iframe[src*="funcaptcha"], iframe[title*="erification" i], iframe[title*="challenge" i], #arkose-container, [id*="arkoseFrame"], #fc-iframe-wrap, [id*="funcaptcha"]')
  ];
  const hasVisibleCaptcha = captchaCandidates.some(isVisibleCaptcha);
  if (hasVisibleCaptcha) return 'captcha';

  // ----- Roblox rejected the username (inappropriate / taken / bad characters): new one. -----
  // Only when the field holds the username we meant (not mid-retype), and at most once every
  // few seconds so one error doesn't burn through every attempt before Roblox re-checks.
  if (user && user.value === data.username &&
      (!window.__amBadAt || Date.now() - window.__amBadAt > 2500)) {
    const txt = (document.body ? document.body.innerText : '').toLowerCase();
    const bad = /username[^]{0,60}(not appropriate|inappropriate|already in use|already taken|is taken|unavailable|not available|isn.?t available|can.?t be used|not allowed|may only contain|can only contain)/.test(txt)
             || /(not appropriate|inappropriate)[^]{0,40}roblox/.test(txt);
    if (bad) { window.__amBadAt = Date.now(); window.__amSubmitSig = ''; window.__amUserOk = 0; return 'bad-username'; }
  }

  const hasPass = !!document.querySelector('input[type=password]');

  // ----- Email/phone verification step: the user must finish it by hand. -----
  if (!user && !hasPass) {
    const vtxt = (document.body ? document.body.innerText : '').toLowerCase();
    const hasCode = !!document.querySelector('input[type=tel],input[type=number],input[autocomplete=one-time-code],input[inputmode=numeric]');
    if (hasCode && /(verification code|verify it|check your (email|inbox)|enter the code|we sent|security code|phone number|confirm your email)/.test(vtxt))
      return 'verify';
  }

  // ----- Roblox returned a generic error on this step: allow a few more submits. -----
  if (pass && pass.value === data.password) {
    const txt = (document.body ? document.body.innerText : '').toLowerCase();
    if (/please try again|something went wrong/.test(txt) && (window.__amRetry||0) < 3) {
      window.__amRetry = (window.__amRetry||0) + 1;
      window.__amSubmitSig = ''; // let the submit below fire again
    }
  }

  // The submit button for THIS step, by text and in priority order — "Add password" beats
  // a leftover "Continue" from the previous step, and we never hit "Create a passkey",
  // Google/Apple sign-in, Back or Cancel.
  const buttons = [...document.querySelectorAll('button, [role=button]')].filter(b =>
    visible(b) && !/passkey|google|apple|\bback\b|cancel|already have/.test((b.textContent||'').toLowerCase()));
  const match = re => buttons.find(b => re.test((b.textContent||'').trim().toLowerCase()));
  const btn = document.querySelector('#signup-button')
    || match(/\b(add|set)\s*password\b/) || match(/\bsign\s*up\b/)
    || match(/\b(finish|done|create account)\b/) || match(/\b(continue|next|submit)\b/);

  // Ready to advance: on the password step once the password is in and settled; otherwise
  // once the username is. (Roblox splits sign-up across steps — birthday/username, then a
  // separate "Add a password" step whose own field we must fill and submit too.)
  const onPass = !!pass;
  const ready = onPass ? settled(pass, '__amPassOk', data.password)
                       : settled(user, '__amUserOk', data.username);
  const sig = (user?1:0) + '' + (onPass?1:0) + '|' + (btn ? (btn.textContent||'').trim().toLowerCase().slice(0,16) : '');
  if (ready && btn && !btn.disabled && window.__amSubmitSig !== sig) {
    window.__amSubmitSig = sig;
    btn.click();
    return 'submitted';
  }
  if (ready && window.__amSubmitSig === sig) {
    return 'submitted';
  }
  return onPass ? 'filling-pass' : 'filling-user';
})