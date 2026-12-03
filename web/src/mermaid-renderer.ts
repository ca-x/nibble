import mermaidScript from 'mermaid/dist/mermaid.min.js?url'
import sandboxScript from './mermaid-sandbox.js?raw'

type Diagram = { svg: string; title?: string }

const timeout = 15_000
let connection: Promise<MessagePort> | undefined

function openRenderer() {
  return new Promise<MessagePort>((resolve, reject) => {
    const nonce = btoa(String.fromCharCode(...crypto.getRandomValues(new Uint8Array(16))))
    const scriptUrl = new URL(mermaidScript, window.location.href).href.replaceAll('&', '&amp;').replaceAll('"', '&quot;')
    const policy = `default-src 'none'; script-src 'nonce-${nonce}'; style-src 'unsafe-inline'; base-uri 'none'; form-action 'none'`
    const frame = document.createElement('iframe')
    frame.className = 'mermaid-sandbox'
    frame.title = 'Mermaid renderer'
    frame.tabIndex = -1
    frame.setAttribute('aria-hidden', 'true')
    frame.setAttribute('sandbox', 'allow-scripts')
    frame.referrerPolicy = 'no-referrer'
    frame.srcdoc = `<!doctype html><meta charset="utf-8">
      <meta http-equiv="Content-Security-Policy" content="${policy}">
      <script nonce="${nonce}" src="${scriptUrl}"></script>
      <script nonce="${nonce}">${sandboxScript}</script>`

    const { port1, port2 } = new MessageChannel()
    const timer = window.setTimeout(fail, timeout)
    function fail() {
      window.clearTimeout(timer)
      port1.close()
      frame.remove()
      reject(new Error('Could not start the diagram renderer'))
    }
    frame.addEventListener('load', () => {
      // An opaque sandbox has no addressable origin. Transfer only a dedicated port.
      frame.contentWindow?.postMessage('nibble-mermaid', '*', [port2])
    }, { once: true })
    port1.onmessage = ({ data }) => {
      if (data !== true) {
        fail()
        return
      }
      window.clearTimeout(timer)
      port1.onmessage = null
      resolve(port1)
    }
    document.body.append(frame)
  })
}

export async function renderDiagram(source: string, dark: boolean): Promise<Diagram | null> {
  connection ??= openRenderer().catch(error => {
    connection = undefined
    throw error
  })
  const renderer = await connection

  return new Promise(resolve => {
    const { port1, port2 } = new MessageChannel()
    const timer = window.setTimeout(() => finish(null), timeout)
    function finish(result: Diagram | null) {
      window.clearTimeout(timer)
      port1.close()
      resolve(result)
    }
    port1.onmessage = ({ data }) => {
      if (typeof data?.svg !== 'string' || data.svg.length > 4_000_000) {
        finish(null)
        return
      }
      finish({ svg: data.svg, title: typeof data.title === 'string' ? data.title : undefined })
    }
    renderer.postMessage({ source, dark }, [port2])
  })
}
