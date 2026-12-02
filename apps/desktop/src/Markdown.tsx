import { openUrl } from '@tauri-apps/plugin-opener'
import { Check, Copy } from 'lucide-react'
import { memo, useRef, useState, type ComponentProps } from 'react'
import ReactMarkdown from 'react-markdown'
import rehypeHighlight from 'rehype-highlight'
import remarkGfm from 'remark-gfm'

function CodeBlock(props: ComponentProps<'pre'>) {
  const ref = useRef<HTMLPreElement>(null)
  const [copied, setCopied] = useState(false)
  // rehype-highlight tags the inner <code> with `language-xyz`.
  const child = props.children as { props?: { className?: string } } | undefined
  const lang = /language-(\S+)/.exec(child?.props?.className ?? '')?.[1]

  async function copy() {
    await navigator.clipboard.writeText(ref.current?.innerText ?? '')
    setCopied(true)
    setTimeout(() => setCopied(false), 1200)
  }

  return (
    <div className="code-block">
      <div className="code-head">
        <span className="lang-badge">{lang ?? 'text'}</span>
        <button type="button" onClick={copy} aria-label="Copy code">
          {copied ? <Check size={13} strokeWidth={1.5} /> : <Copy size={13} strokeWidth={1.5} />}
          {copied ? 'Copied' : 'Copy'}
        </button>
      </div>
      <pre ref={ref}>{props.children}</pre>
    </div>
  )
}

/** Links open in the system browser; navigating the app window would replace the UI. */
function Link({ href, children }: ComponentProps<'a'>) {
  return (
    <a
      href={href}
      onClick={(e) => {
        e.preventDefault()
        if (href && /^https?:\/\//.test(href)) void openUrl(href)
      }}
    >
      {children}
    </a>
  )
}

const components = { pre: CodeBlock, a: Link }

export default memo(function Markdown({ text }: { text: string }) {
  return (
    <div className="markdown">
      <ReactMarkdown remarkPlugins={[remarkGfm]} rehypePlugins={[rehypeHighlight]} components={components}>
        {text}
      </ReactMarkdown>
    </div>
  )
})
