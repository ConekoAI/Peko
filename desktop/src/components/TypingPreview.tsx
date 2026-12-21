import { useTypingIn } from "../hooks/useTyping";
import type { Typing } from "../lib/api";
import { typingLine } from "../lib/typing";
import { useTypingNames } from "./TypingLine";

/**
 * A Chats row's second line while someone is typing in that conversation
 * (runtime ADR-161 D2); its usual line otherwise.
 */
export default function TypingPreview({
  channel,
  children,
}: {
  channel: string;
  children: React.ReactNode;
}) {
  const typing = useTypingIn(channel);
  if (typing.length === 0) return <>{children}</>;
  return (
    <Named channel={channel} typing={typing}>
      {children}
    </Named>
  );
}

function Named({
  channel,
  typing,
  children,
}: {
  channel: string;
  typing: Typing[];
  children: React.ReactNode;
}) {
  const line = typingLine(useTypingNames(channel, typing));
  if (!line) return <>{children}</>;
  return (
    <span className="font-medium text-brand-text" data-testid={`typing-preview-${channel}`}>
      {line}
    </span>
  );
}
