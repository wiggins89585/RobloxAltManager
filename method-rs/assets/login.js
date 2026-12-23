// Runs every tick on the login page and reports what it sees. Fills the form once per page load.
(function (user, pass) {
  const nav = performance.getEntriesByType('navigation')[0];
  if (nav && nav.responseStatus === 429) return '429';
  const text = document.body ? document.body.innerText : '';
  const visible = i => i.offsetParent !== null;

  if (/incorrect username or password/i.test(text) && window.__mFilled) return 'wrong';

  const passBox = document.querySelector('#login-password, input[type="password"]');
  // Roblox has changed these ids before, so fall back to labels.
  const userBox = document.querySelector('#login-username, input[name="username"]') ||
    [...document.querySelectorAll('input')].find(i => i.type !== 'password' && i.type !== 'hidden' && visible(i) &&
      /user|email|phone/i.test([i.placeholder, i.getAttribute('aria-label'), i.name, i.id].join(' ')));

  if (passBox && userBox) {
    if (pass && !window.__mFilled) {
      window.__mFilled = true;
      const set = (el, v) => { // React ignores plain .value writes
        Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value').set.call(el, v);
        el.dispatchEvent(new Event('input', { bubbles: true }));
        el.dispatchEvent(new Event('change', { bubbles: true }));
      };
      set(userBox, user);
      set(passBox, pass);
      setTimeout(() => {
        const btn = document.querySelector('#login-button') ||
          [...document.querySelectorAll('button')].find(b => /\b(log\s*in|sign\s*in)\b/i.test(b.textContent || ''));
        if (btn) btn.click();
      }, 400);
    }
    return 'form';
  }

  const codeBox = document.querySelector('input[type=text],input[type=tel],input[type=number],input[autocomplete=one-time-code]');
  if (codeBox && /verification|2-step|two-step|2sv|security code|enter the code|verify it.s you|check your email/i.test(text)) return 'code';
  if (text.trim().length < 20 && !document.querySelector('iframe, input')) return 'blank';
  return 'other';
})
