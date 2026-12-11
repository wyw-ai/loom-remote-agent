'use strict';
const assert = require('node:assert/strict');

// Sample the whole row in one frame, even while the elapsed time is updating.
async function assertCenteredRow(page, row, selectors) {
  const centers = await page.locator(row).evaluate((node, selectors) => selectors.map(selector => {
    const rect = node.querySelector(selector)?.getBoundingClientRect();
    return rect?.width && rect.height ? rect.top + rect.height / 2 : null;
  }), selectors);
  const label = row + ' at ' + page.viewportSize().width + 'px: ' +
    selectors.map((selector, i) => selector + '=' + centers[i]).join(', ');
  assert.ok(!centers.includes(null), 'Missing or hidden control in ' + label);
  assert.ok(Math.max(...centers) - Math.min(...centers) <= 1, 'Uneven vertical centers in ' + label);
}

async function assertFitsHorizontally(page, ...selectors) {
  // The shell clips horizontal overflow, so inspect the nested panels as well.
  const failures = await page.evaluate(selectors => selectors.filter(selector => {
    const node = document.querySelector(selector);
    const rect = node?.getBoundingClientRect();
    return !rect?.width || rect.left < -1 || rect.right > innerWidth + 1 ||
      node.scrollWidth > node.clientWidth;
  }), ['html', ...selectors]);
  assert.deepEqual(failures, [], 'Missing or overflowing containers at ' + page.viewportSize().width + 'px');
}

module.exports = {assertCenteredRow, assertFitsHorizontally};
