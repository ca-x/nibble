// Bundled as text for the opaque-origin iframe. Diagram input arrives over a MessagePort.
window.addEventListener('message', function connect(event) {
  const port = event.ports[0]
  if (event.source !== window.parent || event.data !== 'nibble-mermaid' || !port) return
  window.removeEventListener('message', connect)

  const mermaid = window.mermaid
  if (!mermaid) {
    port.postMessage(false)
    return
  }

  const secure = Object.keys(mermaid.mermaidAPI.getConfig())
  let queue = Promise.resolve()
  let nextId = 0
  port.onmessage = ({ data, ports: [reply] }) => {
    if (!reply) return
    queue = queue.then(async () => {
      try {
        mermaid.initialize({
          startOnLoad: false,
          securityLevel: 'strict',
          htmlLabels: false,
          flowchart: { htmlLabels: false },
          fontFamily: 'system-ui, sans-serif',
          theme: data.dark ? 'dark' : 'neutral',
          suppressErrorRendering: true,
          maxTextSize: 20_000,
          maxEdges: 250,
          secure,
        })
        const { svg } = await mermaid.render(`nibble-diagram-${++nextId}`, data.source)
        const document = new DOMParser().parseFromString(svg, 'image/svg+xml')
        const image = document.documentElement
        if (image.localName !== 'svg' || image.namespaceURI !== 'http://www.w3.org/2000/svg') {
          throw new Error('Expected an SVG diagram')
        }
        // The app displays this as an image, with no DOM event or link bindings.
        image.querySelectorAll('script, foreignObject, image').forEach(node => node.remove())
        const [, , width, height] = (image.getAttribute('viewBox') ?? '').trim().split(/[\s,]+/).map(Number)
        if (Number.isFinite(width) && Number.isFinite(height) && width > 0 && height > 0) {
          image.setAttribute('width', String(width))
          image.setAttribute('height', String(height))
        }
        reply.postMessage({
          svg: new XMLSerializer().serializeToString(image),
          title: image.querySelector('title')?.textContent?.trim().slice(0, 180),
        })
      } catch {
        reply.postMessage(null)
      } finally {
        reply.close()
      }
    })
  }
  port.postMessage(true)
})
