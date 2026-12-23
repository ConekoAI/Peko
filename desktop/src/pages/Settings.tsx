import { ModSettings } from "../components/Mods";
import { track } from "../lib/usage";
import { useState } from "react";
import { useQuery } from "@tanstack/react-query";
import { useTranslation } from "react-i18next";
import { getVersion } from "@tauri-apps/api/app";
import { openUrl, revealItemInDir } from "@tauri-apps/plugin-opener";
import {
  useGenericCredentialList,
  useSetGenericCredential,
  useDeleteCredentialById,
  useCredentialMaterial,
} from "../hooks/useSettings";
import { useModels } from "../hooks/useModels";
import { useEngineStatus } from "../hooks/useEngine";
import { getTheme, setTheme } from "../lib/theme";
import { pekoHomeDir } from "../lib/api";
import { UpdateRow } from "../components/AppUpdate";
import { HAS_WHATS_NEW, WhatsNewDialog } from "../components/WhatsNew";
import {
  LANGUAGES,
  currentLocale,
  getLanguageChoice,
  setLanguage,
  type LanguageChoice,
} from "../i18n";
import { ONBOARDING_KEY, REPLAY_EVENT } from "../components/FirstRunWalkthrough";
import AddModelModal from "../components/modals/AddModelModal";
import PekoMark from "../components/PekoMark";
import ChatgptPlanModal from "../components/modals/ChatgptPlanModal";
import ModelGalleryCard from "../components/models/ModelGalleryCard";
import BlockedPeople from "../components/BlockedPeople";
import YourNameSetting from "../components/YourNameSetting";
import YourPekoSetting from "../components/YourPekoSetting";
import KeepAwakeSetting from "../components/KeepAwakeSetting";
import ComputerSetting from "../components/ComputerSetting";
import LendingSetting from "../components/LendingSetting";
import SharedBrowserSetting from "../components/SharedBrowserSetting";
import PrivacySettings from "../components/PrivacySettings";
import AccountDevices from "../components/AccountDevices";
import HubListingSetting from "../components/HubListingSetting";
import RemoveThisComputer from "../components/RemoveThisComputer";
import NetworkSetting from "../components/NetworkSetting";
import UsageSection from "../components/usage/UsageSection";
import {
  Save,
  Key,
  Info,
  Trash2,
  Loader2,
  Sun,
  Moon,
  Monitor,
  FolderOpen,
  Plus,
  Cpu,
  Eye,
  EyeOff,
  Wrench,
  ExternalLink,
  ChartColumn,
  UserRound,
  MonitorSmartphone,
  ShieldCheck,
  Palette,
  Laptop,
  Network,
} from "lucide-react";
import SettingsShell, { type ShellGroup } from "../components/SettingsShell";
import { YourFace } from "../components/YourProfile";
import { useYourProfile } from "../hooks/useYourProfile";
import { useAccountDevices } from "../hooks/useAccountDevices";
import type { SettingsTab } from "../lib/settingsModal";
import type { CredentialDetail, CredentialKind } from "../types";

const CARD = "card p-5";

function AppearanceSection() {
  const { t } = useTranslation();
  const [theme, setThemeState] = useState(getTheme);
  const [language, setLanguageState] = useState<LanguageChoice>(getLanguageChoice);

  function choose(next: "light" | "dark" | "system") {
    setThemeState(next);
    setTheme(next);
    track("settings_changed", { setting: "theme" });
  }

  return (
    <div className="space-y-4">
      <div className={CARD}>
        <div className="flex items-center justify-between gap-4">
          <div>
            <h3 className="h-section">{t("settings.appearance.theme")}</h3>
            <p className="field-hint mt-0.5">{t("settings.appearance.hint")}</p>
          </div>
        <div role="radiogroup" aria-label={t("settings.appearance.theme")} className="segmented">
          {(["light", "dark", "system"] as const).map((mode) => {
            const Icon = mode === "light" ? Sun : mode === "dark" ? Moon : Monitor;
            return (
              <button
                key={mode}
                role="radio"
                aria-checked={theme === mode}
                onClick={() => choose(mode)}
                className={["segment", theme === mode ? "segment-active" : ""].join(" ")}
              >
                <Icon className="h-3.5 w-3.5" />
                {t(`settings.appearance.${mode}`)}
              </button>
            );
          })}
        </div>
        </div>
      </div>
      <ModSettings />
      <div className={CARD}>
        <div className="flex items-center justify-between gap-4">
          <label htmlFor="settings-language">
            <span className="h-section block">{t("settings.language.title")}</span>
            <span className="field-hint mt-0.5 block">{t("settings.language.hint")}</span>
          </label>
          <select
            id="settings-language"
            value={language}
            onChange={(e) => {
              const next = e.target.value as LanguageChoice;
              setLanguageState(next);
              void setLanguage(next);
              track("settings_changed", { setting: "language" });
            }}
            className="select w-auto"
            data-testid="settings-language"
          >
            <option value="system">{t("settings.language.system")}</option>
            {LANGUAGES.map((l) => (
              <option key={l.code} value={l.code} lang={l.code}>
                {l.name}
              </option>
            ))}
          </select>
        </div>
      </div>
    </div>
  );
}

function AccountSection() {
  return (
    <div className="space-y-4">
      <YourNameSetting className={CARD} />
      <YourPekoSetting className={CARD} />
      <HubListingSetting className={CARD} />
      <BlockedPeople className={CARD} />
    </div>
  );
}

function ComputerSection() {
  return (
    <div className="space-y-4">
      <KeepAwakeSetting className={CARD} />
      <SharedBrowserSetting className={CARD} />
      <ComputerSetting className={CARD} />
      <LendingSetting className={CARD} />
    </div>
  );
}

function StoredKeys() {
  const { t } = useTranslation();
  const { data: credentials, isLoading } = useGenericCredentialList();
  const setCred = useSetGenericCredential();
  const [namespace, setNamespace] = useState("llm");
  const [name, setName] = useState("");
  const [kind, setKind] = useState<CredentialKind>("api_key");
  const [material, setMaterial] = useState("");

  function handleSave(e: React.FormEvent) {
    e.preventDefault();
    if (!name.trim() || !material.trim()) return;
    setCred.mutate(
      {
        namespace: namespace.trim(),
        name: name.trim(),
        kind,
        material: material.trim(),
      },
      {
        onSuccess: () => {
          setName("");
          setMaterial("");
        },
      },
    );
  }

  return (
    <div>
      <div className={CARD}>
        <div className="mb-3">
          <h3 className="h-section">
            {t("settings.keys.title")}
          </h3>
          <p className="field-hint mt-0.5">
            {t("settings.keys.hint")}
          </p>
        </div>

        <form
          data-testid="add-credential-form"
          onSubmit={handleSave}
          className="mb-4 grid grid-cols-2 gap-3 rounded-lg border border-line bg-surface-raised p-4"
        >
          <h4 className="col-span-2 text-xs font-semibold text-fg-soft">{t("settings.keys.add")}</h4>
          <label className="block">
            <span className="field-label mb-1.5 block text-xs">{t("settings.keys.namespace")}</span>
            <input
              type="text"
              value={namespace}
              onChange={(e) => setNamespace(e.target.value)}
              autoCapitalize="off"
              autoCorrect="off"
              spellCheck={false}
              className="input input-sm"
            />
          </label>
          <label className="block">
            <span className="field-label mb-1.5 block text-xs">{t("common.name")}</span>
            <input
              type="text"
              value={name}
              onChange={(e) => setName(e.target.value)}
              placeholder={t("settings.keys.namePlaceholder")}
              autoCapitalize="off"
              autoCorrect="off"
              spellCheck={false}
              className="input input-sm"
            />
          </label>
          <label className="block">
            <span className="field-label mb-1.5 block text-xs">{t("settings.keys.kind")}</span>
            <select
              value={kind}
              onChange={(e) => setKind(e.target.value as CredentialKind)}
              className="select input-sm"
            >
              <option value="api_key">{t("settings.keys.kinds.api_key")}</option>
              <option value="bearer_token">{t("settings.keys.kinds.bearer_token")}</option>
              <option value="oauth_token">{t("settings.keys.kinds.oauth_token")}</option>
              <option value="basic_auth">{t("settings.keys.kinds.basic_auth")}</option>
              <option value="private_key">{t("settings.keys.kinds.private_key")}</option>
              <option value="generic_secret">{t("settings.keys.kinds.generic_secret")}</option>
            </select>
          </label>
          <label className="block">
            <span className="field-label mb-1.5 block text-xs">{t("settings.keys.secret")}</span>
            <input
              type="password"
              value={material}
              onChange={(e) => setMaterial(e.target.value)}
              autoComplete="off"
              className="input input-sm"
            />
          </label>
          <div className="col-span-2 flex justify-end">
            <button
              type="submit"
              disabled={!name.trim() || !material.trim() || setCred.isPending}
              className="btn-primary btn-sm"
            >
              {setCred.isPending ? (
                <Loader2 className="h-3 w-3 animate-spin" />
              ) : (
                <Save className="h-3 w-3" />
              )}
              {t("settings.keys.save")}
            </button>
          </div>
        </form>

        {isLoading && (
          <p className="py-6 text-center text-xs text-fg-muted">
            {t("settings.keys.loading")}
          </p>
        )}

        {!isLoading && (credentials?.length ?? 0) === 0 && (
          <div
            data-testid="credentials-empty-state"
            className="rounded-xl border border-dashed border-line-strong px-4 py-10 text-center"
          >
            <Key className="mx-auto mb-2 h-6 w-6 text-fg-subtle" />
            <p className="text-sm font-medium text-fg-soft">
              {t("settings.keys.empty")}
            </p>
            <p className="mt-1 text-xs text-fg-muted">
              {t("settings.keys.emptyHint")}
            </p>
          </div>
        )}

        {!isLoading && (credentials?.length ?? 0) > 0 && (
          <div
            data-testid="credentials-rows"
            className="rows max-h-[60vh] overflow-y-auto"
          >
            {credentials?.map((c) => (
              <CredentialRow key={c.id} credential={c} />
            ))}
          </div>
        )}
      </div>
    </div>
  );
}

function CredentialRow({ credential }: { credential: CredentialDetail }) {
  const { t } = useTranslation();
  const deleteCred = useDeleteCredentialById();

  return (
    <div
      data-testid={`credential-row-${credential.id}`}
      className="bg-surface-card p-3"
    >
      <div className="flex flex-wrap items-center justify-between gap-2">
        <div className="flex flex-wrap items-center gap-2">
          <span className="font-mono text-xs text-fg">
            {credential.namespace}/{credential.name}
          </span>
          <span className="badge-neutral font-mono">
            {credential.kind}
          </span>
          {credential.lastTestedAt && (
            <span className="text-2xs text-fg-subtle">
              {credential.lastTestedOk ? "✓" : "✗"}{" "}
              {new Date(credential.lastTestedAt).toLocaleString(currentLocale())}
            </span>
          )}
        </div>
        <button
          onClick={() => deleteCred.mutate(credential.id)}
          disabled={deleteCred.isPending}
          className="btn-danger btn-xs border border-danger/30"
        >
          <Trash2 className="h-3 w-3" />
          {t("common.delete")}
        </button>
      </div>
      <RevealButton id={credential.id} />
    </div>
  );
}

function RevealButton({ id }: { id: string }) {
  const { t } = useTranslation();
  const [open, setOpen] = useState(false);
  const { data, isLoading } = useCredentialMaterial(id, open ? "reveal" : "");

  return (
    <div className="mt-2">
      <button
        type="button"
        onClick={() => setOpen((v) => !v)}
        className="inline-flex items-center gap-1 text-2xs text-fg-muted hover:text-fg-soft"
      >
        {open ? <EyeOff className="h-3 w-3" /> : <Eye className="h-3 w-3" />}
        {open ? t("settings.keys.hide") : t("settings.keys.reveal")}
      </button>
      {open && (
        <div className="mt-1">
          {isLoading ? (
            <Loader2 className="h-3 w-3 animate-spin text-fg-subtle" />
          ) : (
            <input
              type="text"
              readOnly
              value={data ?? ""}
              className="input input-sm bg-surface-sunken font-mono text-2xs"
            />
          )}
        </div>
      )}
    </div>
  );
}

function ModelsSection() {
  const { t } = useTranslation();
  const { data: models, isLoading, isError } = useModels();
  const [showAdd, setShowAdd] = useState(false);
  const [showPlan, setShowPlan] = useState(false);

  return (
    <div className="space-y-4">
      <div>
        <div className="mb-4 flex items-center justify-between gap-4">
          <div>
            <p className="text-sm text-fg-muted">
              {t("settings.models.intro")}
            </p>
          </div>
          <button
            onClick={() => setShowAdd(true)}
            data-testid="open-add-model-modal"
            className="btn-primary btn-sm shrink-0"
          >
            <Plus className="h-3.5 w-3.5" />
            {t("settings.models.add")}
          </button>
        </div>

        {isLoading && (
          <p className="py-6 text-center text-xs text-fg-muted">
            {t("settings.models.loading")}
          </p>
        )}

        {!isLoading && !isError && (models?.length ?? 0) === 0 && (
          <div
            data-testid="models-empty-state"
            className="rounded-xl border border-dashed border-line-strong px-4 py-10 text-center"
          >
            <Cpu className="mx-auto mb-2 h-6 w-6 text-fg-subtle" />
            <p className="text-sm font-medium text-fg-soft">
              {t("settings.models.empty")}
            </p>
            <p className="mt-1 text-xs text-fg-muted">
              {t("settings.models.emptyHint")}
            </p>
            <button
              onClick={() => setShowAdd(true)}
              className="btn-primary btn-sm mt-3"
            >
              <Plus className="h-3.5 w-3.5" />
              {t("settings.models.addFirst")}
            </button>
          </div>
        )}

        {!isLoading && !isError && (models?.length ?? 0) > 0 && (
          <div
            data-testid="models-gallery"
          >
            <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
              {models?.map((m) => <ModelGalleryCard key={m.id} model={m} />)}
            </div>
          </div>
        )}

        {isError && (
          <div
            data-testid="models-catalog-unavailable"
            className="rounded-xl border border-warn/25 bg-warn-soft p-4"
          >
            <div className="mb-1 flex items-center gap-2">
              <Info className="h-4 w-4 text-warn" />
              <h3 className="text-sm font-semibold text-warn">
                {t("settings.models.unavailable")}
              </h3>
            </div>
            <p className="text-xs text-warn">
              {t("settings.models.unavailableHint")}
            </p>
          </div>
        )}
      </div>

      <AddModelModal
        open={showAdd}
        onClose={() => setShowAdd(false)}
        onSuccess={() => {}}
        onUsePlan={() => {
          setShowAdd(false);
          setShowPlan(true);
        }}
      />
      <ChatgptPlanModal open={showPlan} onClose={() => setShowPlan(false)} />
    </div>
  );
}

function PekoFolder() {
  const { t } = useTranslation();
  const { data: dir, error } = useQuery({ queryKey: ["peko-home-dir"], queryFn: pekoHomeDir });
  return (
    <div className={CARD}>
      <h3 className="h-section">{t("settings.folder.title")}</h3>
      <p className="field-hint mt-0.5">
        {t("settings.folder.hint")}
      </p>
      <div className="mt-3 flex items-center gap-2">
        <code
          data-testid="peko-home-dir"
          className="min-w-0 flex-1 truncate rounded-lg border border-line bg-surface px-3 py-2 font-mono text-xs text-fg-soft"
        >
          {dir ?? (error ? t("settings.folder.unknown") : "…")}
        </code>
        <button
          type="button"
          disabled={!dir}
          onClick={() => dir && void revealItemInDir(dir)}
          className="btn-secondary btn-sm shrink-0"
        >
          <FolderOpen className="h-3.5 w-3.5" />
          {t("settings.folder.show")}
        </button>
      </div>
    </div>
  );
}

function AdvancedSection() {
  return (
    <div className="space-y-4">
      <PekoFolder />
      <StoredKeys />
    </div>
  );
}

const LINKS = [
  {
    key: "gettingStarted",
    url: "https://github.com/peko-labs/peko/blob/master/docs/getting-started/GETTING_STARTED.md",
  },
  { key: "report", url: "https://github.com/peko-labs/peko/issues" },
] as const;

function AboutSection() {
  const { t } = useTranslation();
  const { data: appVersion } = useQuery({ queryKey: ["app-version"], queryFn: getVersion });
  const { data: engine } = useEngineStatus();
  const engineVersion = engine?.kind === "running" ? engine.version : null;
  const [whatsNewOpen, setWhatsNewOpen] = useState(false);

  function handleReplayOnboarding() {
    localStorage.removeItem(ONBOARDING_KEY);
    window.dispatchEvent(new Event(REPLAY_EVENT));
  }

  return (
    <div className="space-y-4">
      <div className={CARD}>
        <div className="mb-4 flex items-center gap-3">
          <PekoMark className="h-11 w-11" />
          <h3 className="text-lg font-semibold tracking-tight text-fg">Peko</h3>
        </div>
        <dl className="rows text-sm [&>div]:px-4 [&>div]:py-2.5">
          <div className="flex justify-between">
            <dt className="text-fg-muted">{t("settings.about.appVersion")}</dt>
            <dd data-testid="app-version" className="font-medium text-fg">
              {appVersion ?? "…"}
            </dd>
          </div>
          <div className="flex justify-between">
            <dt className="text-fg-muted">{t("settings.about.engineVersion")}</dt>
            <dd data-testid="engine-version" className="font-medium text-fg">
              {engineVersion ?? (engine?.kind === "running" ? "…" : t("settings.about.notRunning"))}
            </dd>
          </div>
          <UpdateRow />
        </dl>
      </div>

      <div className={CARD}>
        <h3 className="h-section mb-2">{t("settings.about.help")}</h3>
        <div className="flex flex-col items-start gap-1">
          {HAS_WHATS_NEW && (
            <button type="button" onClick={() => setWhatsNewOpen(true)} className="link text-sm">
              {t("settings.about.whatsNew")}
            </button>
          )}
          {LINKS.map((link) => (
            <button
              key={link.url}
              type="button"
              onClick={() => void openUrl(link.url)}
              className="link inline-flex items-center gap-1 text-sm"
            >
              {t(`settings.about.${link.key}`)}
              <ExternalLink className="h-3 w-3" />
            </button>
          ))}
        </div>
      </div>

      <div className={CARD}>
        <h3 className="h-section mb-2">{t("settings.about.onboarding")}</h3>
        <p className="mb-3 text-xs text-fg-muted">
          {t("settings.about.onboardingHint")}
        </p>
        <button
          type="button"
          onClick={handleReplayOnboarding}
          className="btn-secondary"
        >
          {t("settings.about.replay")}
        </button>
      </div>
      {whatsNewOpen && <WhatsNewDialog onClose={() => setWhatsNewOpen(false)} />}
    </div>
  );
}

/** You, over the pages: your face, name and handle. */
function You() {
  const { t } = useTranslation();
  const { profile } = useYourProfile();
  if (!profile) return <h2 className="h-section px-1 py-1.5">{t("settings.title")}</h2>;
  return (
    <div className="flex min-w-0 items-center gap-2.5 px-1">
      <YourFace profile={profile} size="md" />
      <div className="min-w-0">
        <p className="truncate text-sm font-semibold leading-tight text-fg">{profile.name}</p>
        <p className="truncate text-xs leading-tight text-fg-muted">
          {profile.onHub && profile.handle ? `@${profile.handle}` : t("settings.title")}
        </p>
      </div>
    </div>
  );
}

export function useSettingsGroups() {
  const { t } = useTranslation();
  // Runtime ADR-111 D6: what waits about your account shows on Devices.
  const waiting = useAccountDevices().data?.security.length ?? 0;

  const groups: ShellGroup<SettingsTab>[] = [
    {
      label: t("settings.groups.you"),
      items: [
        { id: "account", label: t("settings.sections.account"), icon: UserRound },
        { id: "devices", label: t("settings.devices.title"), icon: MonitorSmartphone, badge: waiting },
        { id: "privacy", label: t("settings.privacy.title"), icon: ShieldCheck },
      ],
    },
    {
      label: t("settings.groups.app"),
      items: [
        { id: "appearance", label: t("settings.appearance.title"), icon: Palette },
        { id: "models", label: t("settings.sections.models"), icon: Cpu },
        { id: "usage", label: t("settings.sections.usage"), icon: ChartColumn },
      ],
    },
    {
      label: t("settings.groups.computer"),
      items: [
        { id: "computer", label: t("settings.sections.computer"), icon: Laptop },
        { id: "network", label: t("settings.network.title"), icon: Network },
        { id: "advanced", label: t("settings.sections.advanced"), icon: Wrench },
      ],
    },
    { items: [{ id: "about", label: t("settings.sections.about"), icon: Info }] },
  ];

  return groups;
}

/**
 * Settings: a window over the page you are on, its pages grouped down the
 * left. Opened with `openSettings` (`lib/settingsModal`).
 */
export default function Settings({
  initial = "account",
  onClose = () => {},
}: {
  /** The page it opens on. */
  initial?: SettingsTab;
  onClose?: () => void;
}) {
  const { t } = useTranslation();
  const [active, setActive] = useState<SettingsTab>(initial);
  const groups = useSettingsGroups();
  return (
    <SettingsShell
      label={t("settings.title")}
      head={<You />}
      groups={groups}
      active={active}
      onSelect={setActive}
      onClose={onClose}
      testId="settings-modal"
    >
      {active === "account" && <AccountSection />}
      {active === "devices" && (
        <>
          <AccountDevices className={CARD} />
          <RemoveThisComputer className={CARD} />
        </>
      )}
      {active === "privacy" && <PrivacySettings className={CARD} />}
      {active === "appearance" && <AppearanceSection />}
      {active === "models" && <ModelsSection />}
      {active === "usage" && <UsageSection />}
      {active === "computer" && <ComputerSection />}
      {active === "network" && <NetworkSetting className={CARD} />}
      {active === "advanced" && <AdvancedSection />}
      {active === "about" && <AboutSection />}
    </SettingsShell>
  );
}
