(function () {
  var s1 = document.querySelector('input[name="stage1_name"]');
  var s2 = document.querySelector('input[name="stage2_name"]');
  var out = document.getElementById('stage-name-preview');
  if (!s1 || !s2 || !out) return;
  function update() {
    var v1 = s1.value.trim() || 'Nomination';
    var v2 = s2.value.trim() || 'Election';
    out.textContent = 'Preview: Stage 1: ' + v1 + ', Stage 2: ' + v2;
  }
  s1.addEventListener('input', update);
  s2.addEventListener('input', update);
  update();
})();
