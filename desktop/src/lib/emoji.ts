/**
 * The emoji the composer's picker offers. A short, hand-picked set in a
 * few groups — enough for a chat, small enough to see at once. Any other
 * emoji can still be typed or pasted.
 */

export type EmojiGroupId = "faces" | "hands" | "hearts" | "nature" | "food" | "things";

export const EMOJI_GROUPS: { id: EmojiGroupId; emoji: string[] }[] = [
  {
    id: "faces",
    emoji: [
      "😀", "😄", "😁", "😆", "😅", "😂", "🙂", "😉",
      "😊", "😇", "🥰", "😍", "😘", "😋", "😜", "🤪",
      "🤗", "🤭", "🤔", "🤨", "😐", "😶", "🙄", "😏",
      "😴", "😌", "😎", "🤓", "🥳", "😕", "😮", "😳",
      "🥺", "😢", "😭", "😱", "😤", "😡", "🤯", "🥱",
    ],
  },
  {
    id: "hands",
    emoji: [
      "👍", "👎", "👌", "✌️", "🤞", "🤝", "👏", "🙌",
      "🙏", "💪", "👋", "🤙", "👉", "👈", "👆", "👇",
      "✍️", "🫶", "🤷", "🙋", "🤦", "🙇", "👀", "🧠",
    ],
  },
  {
    id: "hearts",
    emoji: [
      "❤️", "🧡", "💛", "💚", "💙", "💜", "🖤", "🤍",
      "💔", "💕", "💖", "✨", "⭐", "🔥", "💯", "✅",
      "❌", "❓", "❗", "💡", "💤", "🎉", "🎊", "🏆",
    ],
  },
  {
    id: "nature",
    emoji: [
      "🌱", "🌿", "🍀", "🌳", "🌵", "🌸", "🌻", "🍄",
      "🐶", "🐱", "🐰", "🦊", "🐻", "🐼", "🐸", "🐧",
      "🦉", "🐝", "🦋", "🐢", "☀️", "🌙", "🌈", "☔",
    ],
  },
  {
    id: "food",
    emoji: [
      "☕", "🍵", "🧋", "🍺", "🍷", "🥤", "🍎", "🍓",
      "🍉", "🥑", "🍞", "🧀", "🍕", "🍔", "🍜", "🍣",
      "🍙", "🍰", "🍪", "🍫", "🍿", "🥗", "🍳", "🎂",
    ],
  },
  {
    id: "things",
    emoji: [
      "💻", "📱", "⌨️", "🖥️", "📎", "📌", "📝", "📚",
      "📅", "⏰", "📈", "📦", "🔧", "🔒", "🔑", "🔍",
      "💬", "📣", "🎵", "🎮", "🚀", "✈️", "🏠", "💰",
    ],
  },
];

/**
 * `text` with `insert` put in place of the selection (`start`–`end`),
 * and where the caret belongs afterwards.
 */
export function insertAt(
  text: string,
  insert: string,
  start: number,
  end: number,
): { text: string; caret: number } {
  const from = Math.max(0, Math.min(start, text.length));
  const to = Math.max(from, Math.min(end, text.length));
  return { text: text.slice(0, from) + insert + text.slice(to), caret: from + insert.length };
}
