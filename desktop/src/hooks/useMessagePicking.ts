import { useEffect, useMemo, useState } from "react";
import { useTranslation } from "react-i18next";

import { messagesExport } from "../lib/api";
import { buildExport, exportFileName, type PickedMessage } from "../lib/pickedMessages";

/** The conversation messages are picked in, as exports and forwards name it. */
export interface PickingChat {
  /** Its name: the peko, the person, or the group. */
  name: string;
  /** A group, not a chat with one peko or person. */
  group?: boolean;
}

/**
 * Picking messages in a conversation to export or forward (issue #817):
 * the same in a peko's chat, a group and a DM with a person. Holds which
 * messages are picked, by id, and writes the export. Picking ends when
 * the conversation changes (`conversation`), on Escape, and after an
 * export or a forward. One message can also be forwarded by itself,
 * without picking (`forwardOne`).
 */
export function useMessagePicking(conversation: string) {
  const { t } = useTranslation();
  // `null` while no messages are being picked.
  const [picked, setPicked] = useState<Set<string> | null>(null);
  const [forwardOpen, setForwardOpen] = useState(false);
  // The one message being forwarded by itself, while its dialog is up.
  const [single, setSingle] = useState<string | null>(null);
  const [exporting, setExporting] = useState(false);
  const [note, setNote] = useState<{ failed: boolean; text: string } | null>(null);

  useEffect(() => {
    setPicked(null);
    setSingle(null);
    setForwardOpen(false);
    setNote(null);
  }, [conversation]);
  // What an export or the forward dialog carries: the one message
  // forwarded by itself, else the picked ones.
  const carried = useMemo(() => (single ? new Set([single]) : picked), [single, picked]);

  // Escape leaves picking, unless the forward dialog is up to take it.
  const picking = picked !== null;
  useEffect(() => {
    if (!picking || forwardOpen) return;
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") setPicked(null);
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [picking, forwardOpen]);

  /** Pick `id`, or let it go; starts picking when nothing is picked. */
  function toggle(id: string) {
    setNote(null);
    setPicked((prev) => {
      const next = new Set(prev ?? []);
      if (!next.delete(id)) next.add(id);
      return next;
    });
  }

  /** Save `messages`, with their files, as one file. */
  async function exportMessages(messages: PickedMessage[], chat: PickingChat) {
    if (messages.length === 0 || exporting) return;
    setExporting(true);
    setNote(null);
    try {
      const content = buildExport(messages, chat.name, {
        title: t(chat.group ? "chat.select.exportTitleGroup" : "chat.select.exportTitle", {
          name: chat.name,
        }),
        files: t("chat.select.files"),
        notHere: t("chat.select.notHere"),
      });
      // No files to carry: the messages are saved as one JSON file.
      const saved = await messagesExport(exportFileName(chat.name, content.files.length > 0), content);
      // Cancelled in the save dialog: the messages stay picked.
      if (saved) {
        setNote({ failed: false, text: t("chat.select.exported", { path: saved }) });
        setPicked(null);
      }
    } catch (err) {
      const reason = err instanceof Error ? err.message : String(err);
      setNote({ failed: true, text: t("chat.select.exportFailed", { reason }) });
    } finally {
      setExporting(false);
    }
  }

  return {
    picked,
    carried,
    picking,
    toggle,
    /** Leave picking. */
    cancel: () => setPicked(null),
    forwardOpen,
    openForward: () => setForwardOpen(true),
    /** Forward the message `id` by itself: straight to the dialog. */
    forwardOne: (id: string) => {
      setNote(null);
      setSingle(id);
      setForwardOpen(true);
    },
    closeForward: () => {
      setForwardOpen(false);
      setSingle(null);
    },
    /**
     * The forward went out: the dialog closes and picking ends. `stayed`
     * names the chats it went to when none of them opened (several at
     * once), so this chat says where it went.
     */
    forwarded: (stayed?: string[]) => {
      setForwardOpen(false);
      setSingle(null);
      setPicked(null);
      if (stayed && stayed.length > 0) {
        setNote({ failed: false, text: t("chat.select.forwardedTo", { names: stayed.join(", ") }) });
      }
    },
    exporting,
    exportMessages,
    note,
  };
}
