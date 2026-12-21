import { useChannelDirectory } from "../hooks/useChannelDirectory";
import { useTypingIn } from "../hooks/useTyping";
import type { Typing } from "../lib/api";
import { typingLine } from "../lib/typing";

/**
 * The line above the message box naming who is typing (runtime
 * ADR-161 D2). Holds its height when empty, so the conversation does not
 * jump as people start and stop.
 */
export default function TypingLine({ names, more = 0 }: { names: string[]; more?: number }) {
  const line = typingLine(names, more);
  return (
    <p
      className="h-4 truncate px-1 text-2xs text-fg-muted"
      aria-live="polite"
      data-testid="typing-line"
    >
      {line}
    </p>
  );
}

/** The line for a conversation this computer's engine keeps. */
export function ChannelTypingLine({ channel }: { channel: string | null }) {
  const typing = useTypingIn(channel);
  if (!channel || typing.length === 0) return <TypingLine names={[]} />;
  return <NamedTypingLine channel={channel} typing={typing} />;
}

/** Named by the conversation's own directory, only while someone types. */
function NamedTypingLine({ channel, typing }: { channel: string; typing: Typing[] }) {
  return <TypingLine names={useTypingNames(channel, typing)} />;
}

/** Each typist's name as the conversation shows it; never you. */
export function useTypingNames(channel: string, typing: Typing[]): string[] {
  const directory = useChannelDirectory(channel);
  return typing.flatMap((entry) => {
    const who = directory.resolve(entry.actor);
    return who.isYou ? [] : [who.label];
  });
}
