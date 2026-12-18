import { useEffect, useRef, useState } from "react";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { invoke } from "@tauri-apps/api/core";
import { openUrl } from "@tauri-apps/plugin-opener";
import { useTranslation } from "react-i18next";
import { applyMod, offerMod, type ThemeMod } from "../lib/mods";

interface Library {
  installed: ThemeMod[];
  active: string | null;
  broken: string[];
}

const key = ["theme-mods"];
function useLibrary() {
  return useQuery({
    queryKey: key,
    queryFn: () => invoke<Library>("mods_list"),
    retry: false,
    gcTime: 0,
  });
}

type Change =
  | { command: "mod_install"; manifest: string }
  | { command: "mod_remove"; id: string }
  | { command: "mod_select"; id: string | null };

function useChange() {
  const client = useQueryClient();
  return useMutation({
    mutationFn: ({ command, ...args }: Change) => invoke(command, args),
    onSuccess: () => client.invalidateQueries({ queryKey: key }),
  });
}

export function Swatches({ theme }: { theme: ThemeMod }) {
  return (
    <div className="flex shrink-0 -space-x-1.5" aria-hidden>
      {[theme.light, theme.dark].map((color) => (
        <span
          key={color}
          className="size-6 rounded-full border-2 border-surface-card"
          style={{ backgroundColor: color }}
        />
      ))}
    </div>
  );
}

export function ModHost() {
  const { data, isError } = useLibrary();
  const [offer, setOffer] = useState<string | null>(null);
  useEffect(() => {
    const preview = (e: Event) => {
      const source = (e as CustomEvent).detail;
      // A second OS callback or an incoming URL cannot replace an open prompt.
      if (typeof source === "string") setOffer((current) => current ?? source);
    };
    window.addEventListener("peko-mod-preview", preview);
    return () => window.removeEventListener("peko-mod-preview", preview);
  }, []);
  useEffect(() => {
    applyMod(data?.installed.find((m) => m.id === data.active));
    return () => applyMod();
  }, [data]);
  return offer !== null ? (
    <Install
      manifest={offer}
      library={data}
      failed={isError}
      close={() => setOffer(null)}
    />
  ) : null;
}

function Install({
  manifest,
  library,
  failed,
  close,
}: {
  manifest: string;
  library?: Library;
  failed: boolean;
  close: () => void;
}) {
  const { t } = useTranslation();
  const dialog = useRef<HTMLDialogElement>(null);
  useEffect(() => {
    const node = dialog.current!;
    node.showModal();
    return () => node.close();
  }, []);
  const preview = useQuery({
    queryKey: ["mod-preview", manifest],
    queryFn: () => invoke<ThemeMod>("mod_preview", { manifest }),
    retry: false,
    gcTime: 0,
  });
  const change = useChange();
  const theme = preview.data;
  const existing = library?.installed.find((m) => m.id === theme?.id);
  const replace = existing || library?.broken.includes(theme?.id ?? "");
  return (
    <dialog
      ref={dialog}
      aria-labelledby="install-theme"
      onCancel={(e) => {
        e.preventDefault();
        if (!change.isPending) close();
      }}
      className="m-auto w-full max-w-sm rounded-xl border border-line bg-surface-card p-5 text-fg shadow-pop backdrop:bg-black/50"
    >
      <h2 id="install-theme" className="modal-title">
        {t("settings.mods.title")}
      </h2>
      {theme && (
        <div className="my-4 flex items-center gap-3 rounded-lg border border-line p-3">
          <div className="flex shrink-0 overflow-hidden rounded-lg border border-line" aria-hidden>
            {[theme.light, theme.dark].map((color, index) => (
              <div
                key={color}
                className="flex h-14 w-10 flex-col justify-center gap-1.5 px-2"
                style={{
                  backgroundColor: `color-mix(in srgb, ${color} ${theme.tint}%, ${index ? "#17181b" : "#fafafa"})`,
                  color,
                }}
              >
                <span className="h-1.5 w-4 rounded-full bg-current" />
                <span className="h-1.5 w-5 self-end rounded-full bg-current opacity-50" />
                <span className="h-1.5 w-3 rounded-full bg-current" />
              </div>
            ))}
          </div>
          <div className="min-w-0 break-words text-sm font-medium">
            {theme.name}
            <p className="font-mono text-xs text-fg-muted">
              {theme.id} · {existing && `v${existing.version} → `}v{theme.version}
            </p>
          </div>
        </div>
      )}
      <p className="field-hint mt-2">{t("settings.mods.scope")}</p>
      {(failed || preview.isError || change.isError) && (
        <p className="note-danger mt-3" role="alert">
          {t("settings.mods.error")}
        </p>
      )}
      <div className="mt-5 flex justify-end gap-2">
        <button
          className="btn-secondary"
          disabled={change.isPending}
          onClick={close}
        >
          {t("common.cancel")}
        </button>
        {theme && (
          <button
            className="btn-primary"
            disabled={failed || !library || change.isPending}
            onClick={() =>
              change.mutate(
                { command: "mod_install", manifest },
                { onSuccess: close },
              )
            }
          >
            {t(replace ? "settings.mods.replace" : "settings.mods.install")}
          </button>
        )}
      </div>
    </dialog>
  );
}

export function ModSettings() {
  const { t } = useTranslation();
  const library = useLibrary();
  const change = useChange();
  const data = library.data;
  return (
    <section className="card space-y-3 p-5">
      <h3 className="h-section">{t("settings.mods.title")}</h3>
      <p className="field-hint">{t("settings.mods.scope")}</p>
      {data?.installed.map((m) => (
        <div
          key={m.id}
          className="flex flex-wrap items-center gap-2 border-t border-line pt-3"
        >
          <Swatches theme={m} />
          <span className="min-w-0 flex-1 break-words text-sm">
            {m.name} · v{m.version}
          </span>
          <button
            className="btn-secondary btn-sm"
            disabled={change.isPending}
            aria-pressed={m.id === data.active}
            onClick={() =>
              change.mutate({
                command: "mod_select",
                id: m.id === data.active ? null : m.id,
              })
            }
          >
            {t(
              m.id === data.active
                ? "settings.mods.disable"
                : "settings.mods.use",
            )}
          </button>
          <button
            className="btn-danger btn-sm"
            disabled={change.isPending}
            onClick={() => change.mutate({ command: "mod_remove", id: m.id })}
          >
            {t("common.remove")}
          </button>
        </div>
      ))}
      {data?.broken.map((id) => (
        <div
          key={id}
          className="flex items-center justify-between text-xs text-danger"
        >
          {id} · {t("settings.mods.error")}
          <button
            className="btn-danger btn-sm"
            onClick={() => change.mutate({ command: "mod_remove", id })}
          >
            {t("common.remove")}
          </button>
        </div>
      ))}
      {(library.isError || change.isError) && (
        <p className="note-danger" role="alert">
          {t("settings.mods.error")}
        </p>
      )}
      <div className="flex flex-wrap gap-2">
        <button
          className="btn-secondary btn-sm"
          onClick={() => void openUrl("https://pekohub.ai/search?kinds=mod")}
        >
          {t("settings.mods.browse")}
        </button>
        <label className="btn-ghost btn-sm cursor-pointer focus-within:ring-2">
          {t("settings.mods.import")}
          <input
            className="sr-only"
            type="file"
            accept=".toml"
            onChange={async (e) => {
              const file = e.target.files?.[0];
              e.target.value = "";
              if (file)
                offerMod(
                  file.size <= 1024 ? await file.text().catch(() => "") : "",
                );
            }}
          />
        </label>
      </div>
    </section>
  );
}
