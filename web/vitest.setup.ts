import { cleanup } from '@testing-library/react';
import { beforeEach } from 'vitest';
import { startSdkTestSession } from './src/lib/test-utils/ui-sdk';

beforeEach(({ onTestFinished }) => {
  const finish = startSdkTestSession();
  onTestFinished(() => {
    try {
      cleanup();
    } finally {
      finish();
    }
  });
});

// jsdom lacks ResizeObserver; UI SDK and Recharts measure through it.
global.ResizeObserver = class ResizeObserver {
  observe() {}
  unobserve() {}
  disconnect() {}
};

// jsdom lacks pointer capture for popovers and sliders.
if (!HTMLElement.prototype.hasPointerCapture) {
  HTMLElement.prototype.hasPointerCapture = () => false;
}
if (!HTMLElement.prototype.setPointerCapture) {
  HTMLElement.prototype.setPointerCapture = () => {};
}
if (!HTMLElement.prototype.releasePointerCapture) {
  HTMLElement.prototype.releasePointerCapture = () => {};
}

// UI SDK's framework testing setup renders popups without emulating the
// native top layer or animations. Those behaviors need a real browser.
if (!HTMLElement.prototype.showPopover || !HTMLElement.prototype.hidePopover) {
  HTMLElement.prototype.showPopover ??= () => {};
  HTMLElement.prototype.hidePopover ??= () => {};

  const style = document.createElement('style');
  style.textContent = '[popover]:not([hidden]) { display: block !important }';
  document.head.append(style);
}
Element.prototype.getAnimations ??= () => [];

// Like UI SDK's primitive test mount, let focus and agent reads tell visible
// elements from hidden ones without pretending jsdom computes geometry.
Element.prototype.checkVisibility ??= function (this: Element) {
  if (!this.isConnected) return false;

  const style = getComputedStyle(this);
  if (
    style.display === 'none' ||
    style.display === 'contents' ||
    style.visibility === 'hidden' ||
    style.visibility === 'collapse'
  ) {
    return false;
  }

  for (
    let ancestor = this.parentElement;
    ancestor;
    ancestor = ancestor.parentElement
  ) {
    if (getComputedStyle(ancestor).display === 'none') return false;
  }

  return true;
};
