(function () {
  try {
    if (!location.hostname.endsWith('roblox.com')) return;
    if (window.PublicKeyCredential) {
      PublicKeyCredential.isUserVerifyingPlatformAuthenticatorAvailable = () => Promise.resolve(false);
      PublicKeyCredential.isConditionalMediationAvailable = () => Promise.resolve(false);
    }
    if (navigator.credentials) {
      const origCreate = navigator.credentials.create ? navigator.credentials.create.bind(navigator.credentials) : null;
      const origGet = navigator.credentials.get ? navigator.credentials.get.bind(navigator.credentials) : null;
      if (origCreate) {
        navigator.credentials.create = function (options) {
          if (options && options.publicKey) {
            return Promise.reject(new DOMException('Passkeys disabled', 'NotAllowedError'));
          }
          return origCreate(options);
        };
      }
      if (origGet) {
        navigator.credentials.get = function (options) {
          if (options && options.publicKey && options.mediation === 'conditional') {
            return Promise.reject(new DOMException('Passkeys disabled', 'NotAllowedError'));
          }
          return origGet(options);
        };
      }
    }
  } catch (e) { }
})();
