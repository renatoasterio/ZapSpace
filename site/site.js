// The account of the little conversation: its colour and its name change together.
(function () {
  var demo = document.getElementById('demo');
  if (!demo) return;
  var chips = demo.querySelectorAll('.chip');
  chips.forEach(function (chip) {
    chip.addEventListener('click', function () {
      chips.forEach(function (other) { other.setAttribute('aria-pressed', String(other === chip)); });
      demo.style.setProperty('--c', chip.dataset.color);
      document.getElementById('demo-via').textContent = chip.dataset.name;
      document.getElementById('demo-as').textContent = chip.dataset.name;
    });
  });
})();

// The download buttons: the visitor's system first, and the files of the newest version
// when GitHub tells them. Without an answer, every button leads to the versions page.
(function () {
  var agent = navigator.userAgent || '';
  var os = /Windows/i.test(agent) ? 'win' : /Mac/i.test(agent) && !/iPhone|iPad/i.test(agent) ? 'mac' : /Linux/i.test(agent) && !/Android/i.test(agent) ? 'linux' : null;
  var names = { mac: 'Baixar para macOS', win: 'Baixar para Windows', linux: 'Baixar para Linux (.deb)' };
  var endings = { mac: '.dmg', win: '.exe', linux: '.deb' };
  var main = document.getElementById('baixar-principal');
  if (os) {
    main.textContent = names[os];
    var mine = document.querySelector('.systems li[data-os="' + os + '"]');
    if (mine) mine.parentNode.prepend(mine);
  }
  fetch('https://api.github.com/repos/renatoasterio/ZapSpace/releases/latest')
    .then(function (answer) { return answer.ok ? answer.json() : null; })
    .then(function (release) {
      if (!release || !release.assets) return;
      var found = {};
      release.assets.forEach(function (asset) {
        Object.keys(endings).forEach(function (key) {
          if (asset.name.toLowerCase().endsWith(endings[key])) found[key] = asset.browser_download_url;
        });
      });
      document.querySelectorAll('[data-asset]').forEach(function (link) {
        var key = Object.keys(endings).find(function (key) { return endings[key] === link.dataset.asset; });
        if (found[key]) link.href = found[key];
      });
      if (os && found[os]) main.href = found[os];
      var version = (release.tag_name || '').replace(/^v/, '');
      if (version) {
        document.getElementById('versao').textContent = 'Versão ' + version + '. Grátis e de código aberto, sob a licença MIT.';
        document.getElementById('versao-baixar').textContent = 'Versão ' + version + ', a mais recente.';
      }
    })
    .catch(function () {});
})();
