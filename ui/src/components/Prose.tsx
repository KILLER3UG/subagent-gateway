import { memo, useRef, useState } from "react";
import type { ReactNode } from "react";
import ReactMarkdown from "react-markdown";
import type { Components } from "react-markdown";
import rehypeHighlight from "rehype-highlight";
import remarkGfm from "remark-gfm";
import { copyText } from "../clipboard";
import { CheckIcon, CopyIcon } from "./icons";

function CodeBlock({ children }: { children?: ReactNode }) {
  const code = useRef<HTMLPreElement>(null);
  const [copied, setCopied] = useState(false);
  const className = (children as { props?: { className?: string } } | undefined)?.props?.className ?? "";
  const language = /language-([\w+#-]+)/.exec(className)?.[1];
  const copy = async () => {
    try {
      await copyText(code.current?.textContent?.replace(/\n$/, "") ?? "");
      setCopied(true);
      window.setTimeout(() => setCopied(false), 1500);
    } catch {
      // The text can still be selected by hand.
    }
  };
  return (
    <div className="code">
      <div className="code-head">
        <span>{language ?? "text"}</span>
        <button onClick={() => void copy()} aria-label="Copy code">
          {copied ? <CheckIcon /> : <CopyIcon />}
          {copied ? "Copied" : "Copy"}
        </button>
      </div>
      <pre ref={code}>{children}</pre>
    </div>
  );
}

const components: Components = {
  pre: ({ children }) => <CodeBlock>{children}</CodeBlock>,
  table: ({ children }) => (
    <div className="table-wrap">
      <table>{children}</table>
    </div>
  ),
  // A model's answer must not make this page call out to another server.
  img: ({ src, alt }) => <a href={typeof src === "string" ? src : undefined}>{alt || "image"}</a>,
};

/** Prompts rely on single line breaks, which Markdown would join. */
function keepBreaks(text: string): string {
  return text
    .split(/(```[\s\S]*?(?:```|$))/)
    .map((part, index) => (index % 2 ? part : part.replace(/([^\n])\n(?!\n)/g, "$1  \n")))
    .join("");
}

/** The page redraws every second for its clocks; the text need not. */
export default memo(function Prose({ text, breaks = false }: { text: string; breaks?: boolean }) {
  return (
    <div className="md">
      <ReactMarkdown remarkPlugins={[remarkGfm]} rehypePlugins={[rehypeHighlight]} components={components}>
        {breaks ? keepBreaks(text) : text}
      </ReactMarkdown>
    </div>
  );
});
