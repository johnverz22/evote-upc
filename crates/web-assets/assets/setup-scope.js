(function () {
  function syncScopeFields() {
    var scopeSel = document.querySelector('select[name="scope"]');
    if (!scopeSel) return;
    var scope = scopeSel.value;

    var districtWrap = document.querySelector('[data-district-wrap]');
    var sectionWrap = document.querySelector('[data-section-wrap]');
    if (districtWrap) {
      districtWrap.hidden = scope === 'national';
    }
    if (sectionWrap) {
      sectionWrap.hidden = scope !== 'section';
    }

    var districtSel = document.querySelector('select[name="district"]');
    var newDistrictWrap = document.querySelector('[data-new-district-wrap]');
    if (districtSel && newDistrictWrap) {
      newDistrictWrap.hidden = districtSel.value !== '__new__';
    }

    var sectionSel = document.querySelector('select[name="section"]');
    var newSectionWrap = document.querySelector('[data-new-section-wrap]');
    if (sectionSel && newSectionWrap) {
      newSectionWrap.hidden = sectionSel.value !== '__new__';
    }
  }

  document.addEventListener('DOMContentLoaded', syncScopeFields);
  document.addEventListener('change', function (e) {
    if (
      e.target &&
      (e.target.name === 'scope' ||
        e.target.name === 'district' ||
        e.target.name === 'section')
    ) {
      syncScopeFields();
    }
  });
  document.addEventListener('htmx:afterSwap', function (e) {
    if (e.target && e.target.id === 'section-field') {
      syncScopeFields();
    }
  });
})();
