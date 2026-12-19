
window.__qmdvQueue = Promise.resolve();
window.__qmdvNext = function (task) {
  // Keep the chain alive even when a single task rejects; the task itself
  // reports its own errors over IPC.
  window.__qmdvQueue = window.__qmdvQueue.then(task).catch(function () {});
};
window.__qmdvTimeout = function (promise, ms, label) {
  return Promise.race([promise, new Promise(function (_, reject) {
    setTimeout(function () { reject(new Error(label + ' timed out')); }, ms);
  })]);
};

window.__qmdvRender = function (id, src, dark) {
  window.__qmdvNext(async function () {
    try {
      mermaid.initialize({
        startOnLoad: false,
        securityLevel: 'strict',
        theme: dark ? 'dark' : 'default',
        htmlLabels: false,
        flowchart: { htmlLabels: false, useMaxWidth: false },
        sequence: { useMaxWidth: false },
        gantt: { useMaxWidth: false },
        class: { useMaxWidth: false },
        state: { useMaxWidth: false },
        pie: { useMaxWidth: false },
        er: { useMaxWidth: false }
      });
      const out = await window.__qmdvTimeout(
        mermaid.render('qmdv_diagram_' + id, src),
        15000,
        'Mermaid'
      );
      window.ipc.postMessage(JSON.stringify({ id: id, ok: true, svg: out.svg }));
    } catch (error) {
      window.ipc.postMessage(JSON.stringify({
        id: id,
        ok: false,
        error: String((error && error.message) || error)
      }));
    }
  });
};

// HiDPI canvas scale, bounded by the PNG budget enforced on the Rust side
// (4096 px per side, 2 MP total).
function qmdvKatexScale(width, height) {
  let scale = Math.min(2, 4096 / Math.max(1, width), 4096 / Math.max(1, height));
  const pixels = width * height * scale * scale;
  if (pixels > 2000000) {
    scale *= Math.sqrt(2000000 / pixels);
  }
  return Math.max(0.05, scale);
}

async function qmdvKatexRasterize(tex, displayMode, fontSizePx, colorHex, maxWidthPx) {
  if (!window.katex || typeof window.katex.renderToString !== 'function') {
    throw new Error('katex.js is unavailable');
  }
  const html = window.katex.renderToString(tex, {
    displayMode: !!displayMode,
    throwOnError: false,
    strict: false,
    trust: false,
    output: 'html'
  });

  let host = document.getElementById('qmdv-measure');
  if (!host) {
    host = document.createElement('div');
    host.id = 'qmdv-measure';
    host.style.cssText = 'position:fixed;left:-100000px;top:0;visibility:hidden;' +
      'display:inline-block;white-space:nowrap;line-height:1;';
    document.body.appendChild(host);
  }
  const basePx = Math.max(1, fontSizePx || 16);
  let sizePx = basePx;
  host.style.fontSize = sizePx + 'px';
  host.style.color = colorHex || '#000000';
  host.innerHTML = html;

  // Force a layout pass so the KaTeX fonts referenced by this formula start
  // loading, then wait for them: metrics and rasterization must use the real
  // glyphs, not a fallback font.
  let rect = host.getBoundingClientRect();
  if (document.fonts && document.fonts.ready) {
    await document.fonts.ready;
    rect = host.getBoundingClientRect();
  }
  let width = Math.max(1, rect.width);
  let height = Math.max(1, rect.height);
  const maxWidth = Math.max(1, maxWidthPx || width);
  if (width > maxWidth) {
    sizePx = basePx * (maxWidth / width);
    host.style.fontSize = sizePx + 'px';
    rect = host.getBoundingClientRect();
    width = Math.max(1, rect.width);
    height = Math.max(1, rect.height);
  }
  // Do not keep the formula HTML around in the measurement host.
  host.textContent = '';

  const css = document.getElementById('qmdv-katex-css');
  const pad = 1;
  const svgWidth = Math.ceil(width) + pad * 2;
  const svgHeight = Math.ceil(height) + pad * 2;
  const inner = '<div xmlns="http://www.w3.org/1999/xhtml" ' +
    'style="margin:0;padding:' + pad + 'px;display:inline-block;white-space:nowrap;' +
    'line-height:1;font-size:' + sizePx + 'px;color:' + (colorHex || '#000000') + ';">' +
    html + '</div>';
  const svg = '<svg xmlns="http://www.w3.org/2000/svg" width="' + svgWidth + '" height="' +
    svgHeight + '"><style type="text/css"><![CDATA[' + (css ? css.textContent : '') +
    ']]></style><foreignObject width="100%" height="100%">' + inner +
    '</foreignObject></svg>';
  const url = 'data:image/svg+xml;charset=utf-8,' + encodeURIComponent(svg);

  const image = await new Promise(function (resolve, reject) {
    const img = new Image();
    img.onload = function () { resolve(img); };
    img.onerror = function () { reject(new Error('KaTeX SVG rasterization failed')); };
    img.src = url;
  });

  // The canvas is tainted only if the SVG references an external resource.
  // Every KaTeX font is a data URI and nothing else is referenced, so
  // `toDataURL` is guaranteed to work fully offline.
  const scale = qmdvKatexScale(svgWidth, svgHeight);
  const canvas = document.createElement('canvas');
  canvas.width = Math.max(1, Math.round(svgWidth * scale));
  canvas.height = Math.max(1, Math.round(svgHeight * scale));
  const context = canvas.getContext('2d');
  context.clearRect(0, 0, canvas.width, canvas.height);
  context.drawImage(image, 0, 0, canvas.width, canvas.height);
  const data = canvas.toDataURL('image/png');
  const comma = data.indexOf(',');
  if (comma < 0) {
    throw new Error('PNG encoding failed');
  }
  return {
    png: data.substring(comma + 1),
    width: canvas.width,
    height: canvas.height,
    boxWidth: svgWidth,
    boxHeight: svgHeight
  };
}

window.__qmdvKatex = function (id, tex, displayMode, fontSizePx, colorHex, maxWidthPx) {
  window.__qmdvNext(async function () {
    try {
      const out = await window.__qmdvTimeout(
        qmdvKatexRasterize(tex, displayMode, fontSizePx, colorHex, maxWidthPx),
        15000,
        'KaTeX'
      );
      window.ipc.postMessage(JSON.stringify({
        id: id,
        kind: 'math',
        ok: true,
        png: out.png,
        width: out.width,
        height: out.height,
        boxWidth: out.boxWidth,
        boxHeight: out.boxHeight
      }));
    } catch (error) {
      window.ipc.postMessage(JSON.stringify({
        id: id,
        kind: 'math',
        ok: false,
        error: String((error && error.message) || error)
      }));
    }
  });
};

async function qmdvImageRasterize(dataUrl, maxEdge, maxPixels) {
  if (typeof dataUrl !== 'string' || dataUrl.indexOf('data:image/') !== 0) {
    throw new Error('invalid image data URL');
  }
  // Base64 expansion of the 16 MiB binary cap plus a small header allowance.
  if (dataUrl.length > 22400000) {
    throw new Error('image data URL is too large');
  }
  const img = new Image();
  img.src = dataUrl;
  await img.decode();
  const naturalWidth = img.naturalWidth;
  const naturalHeight = img.naturalHeight;
  if (!naturalWidth || !naturalHeight || naturalWidth > 32768 || naturalHeight > 32768) {
    throw new Error('invalid image dimensions');
  }
  const edgeLimit = Math.max(1, Math.min(4096, Math.floor(maxEdge || 4096)));
  const pixelLimit = Math.max(1, Math.min(4000000, Math.floor(maxPixels || 2500000)));
  const naturalPixels = naturalWidth * naturalHeight;
  let scale = Math.min(1, edgeLimit / Math.max(naturalWidth, naturalHeight));
  if (naturalPixels * scale * scale > pixelLimit) {
    scale = Math.sqrt(pixelLimit / naturalPixels);
  }
  scale = Math.max(0.01, scale);
  let width = Math.max(1, Math.min(edgeLimit, Math.floor(naturalWidth * scale)));
  let height = Math.max(1, Math.min(edgeLimit, Math.floor(naturalHeight * scale)));
  while (width * height > pixelLimit) {
    if (width >= height && width > 1) {
      width -= 1;
    } else if (height > 1) {
      height -= 1;
    } else {
      break;
    }
  }
  const canvas = document.createElement('canvas');
  canvas.width = width;
  canvas.height = height;
  const context = canvas.getContext('2d');
  if (!context) {
    throw new Error('2d canvas unavailable');
  }
  context.clearRect(0, 0, width, height);
  context.drawImage(img, 0, 0, width, height);
  const data = canvas.toDataURL('image/png');
  const comma = data.indexOf(',');
  if (comma < 0) {
    throw new Error('PNG encoding failed');
  }
  return {
    png: data.substring(comma + 1),
    width: width,
    height: height,
    naturalWidth: naturalWidth,
    naturalHeight: naturalHeight
  };
}

window.__qmdvImageRasterize = function (id, dataUrl, maxEdge, maxPixels) {
  window.__qmdvNext(async function () {
    try {
      const out = await window.__qmdvTimeout(
        qmdvImageRasterize(dataUrl, maxEdge, maxPixels),
        10000,
        'Image'
      );
      window.ipc.postMessage(JSON.stringify({
        id: id,
        kind: 'image',
        ok: true,
        png: out.png,
        width: out.width,
        height: out.height,
        naturalWidth: out.naturalWidth,
        naturalHeight: out.naturalHeight
      }));
    } catch (error) {
      window.ipc.postMessage(JSON.stringify({
        id: id,
        kind: 'image',
        ok: false,
        error: String((error && error.message) || error)
      }));
    }
  });
};
