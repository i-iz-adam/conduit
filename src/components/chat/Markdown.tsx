import ReactMarkdown, { type Components } from "react-markdown";
import remarkGfm from "remark-gfm";

/**
 * Renders assistant text as Markdown. react-markdown never renders raw HTML (model output is untrusted), and links are
 * shown but never followed: a click inside the WebView would navigate the whole app away from Conduit.
 */
const components: Components = {
  p: ({ children }) => <p className="my-1.5 first:mt-0 last:mb-0">{children}</p>,
  strong: ({ children }) => <strong className="font-semibold text-white">{children}</strong>,
  em: ({ children }) => <em className="italic">{children}</em>,
  a: ({ href, children }) => (
    <a href={href} title={href} onClick={(e) => e.preventDefault()} className="cursor-default text-cyan-300 underline decoration-cyan-300/40 underline-offset-2">
      {children}
    </a>
  ),
  ul: ({ children }) => <ul className="my-1.5 list-disc space-y-0.5 pl-4">{children}</ul>,
  ol: ({ children }) => <ol className="my-1.5 list-decimal space-y-0.5 pl-4">{children}</ol>,
  h1: ({ children }) => <h3 className="mb-1 mt-2 text-sm font-semibold text-white first:mt-0">{children}</h3>,
  h2: ({ children }) => <h3 className="mb-1 mt-2 text-sm font-semibold text-white first:mt-0">{children}</h3>,
  h3: ({ children }) => <h4 className="mb-1 mt-2 text-xs font-semibold text-white first:mt-0">{children}</h4>,
  blockquote: ({ children }) => <blockquote className="my-1.5 border-l-2 border-indigo-400/40 pl-2.5 text-indigo-200/80">{children}</blockquote>,
  hr: () => <hr className="my-2" />,
  pre: ({ children }) => <pre className="my-1.5 max-w-full overflow-x-auto rounded-lg border bg-[#0B0D10] p-2 font-mono text-[11px] leading-5 text-slate-200">{children}</pre>,
  // Inline code gets a chip; code inside <pre> keeps the block styling (its parent resets the chip via `[&_code]`).
  code: ({ children, className }) => (
    <code className={`font-mono text-[11px] ${className ? "" : "rounded bg-black/30 px-1 py-0.5 text-cyan-200"}`}>{children}</code>
  ),
  table: ({ children }) => <div className="my-1.5 max-w-full overflow-x-auto"><table className="w-full border-collapse text-[11px]">{children}</table></div>,
  th: ({ children }) => <th className="border px-2 py-1 text-left font-semibold text-white">{children}</th>,
  td: ({ children }) => <td className="border px-2 py-1">{children}</td>,
};

export function Markdown({ text }: { text: string }) {
  return <ReactMarkdown remarkPlugins={[remarkGfm]} components={components}>{text}</ReactMarkdown>;
}
