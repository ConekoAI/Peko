import { useEffect, useState, type ReactNode } from "react";
import { ArrowRight, ChevronRight, Loader2 } from "lucide-react";
import { useTranslation } from "react-i18next";

import {
  usePrincipalAvatarSet,
  usePrincipalCreate,
  usePrincipalUpdate,
} from "../../hooks/usePrincipals";
import { useModels } from "../../hooks/useModels";
import { seedContents, type SeedCommand, type SeedFile } from "../../lib/api";
import { listStarterSeeds, starterSeedText, type StarterSeed } from "../../lib/starterSeeds";
import { isValidPrincipalName } from "../../lib/validatePrincipalName";
import { randomAvatarPreset } from "../../lib/avatarPresets";
import { pekoIdentity } from "../../lib/pekoIdentity";
import AvatarPicker from "./AvatarPicker";
import BioField from "./BioField";
import type { CroppedPicture } from "./AvatarCropper";
import PekoAvatar, { AvatarGlyph } from "./PekoAvatar";

const NAME_IDEAS = ["nova", "pip", "sage", "juno", "miso", "atlas"];

/**
 * Create a peko: what to start from (blank, or one of PekoHub's starter
 * seeds), a name and an avatar up front; the description and the model
 * sit under "Advanced". The one form behind onboarding and
 * the sidebar's "New peko". Creating it runs the runtime's genesis
 * turn, which can take a minute.
 */
export default function NewPekoForm({
  modelId,
  takenNames,
  onCreated,
  secondary,
}: {
  /** The model to start with; else the first enabled one. */
  modelId?: string;
  takenNames: string[];
  onCreated: (name: string) => void;
  /** Left of the Create button: Back in onboarding, Cancel in the dialog. */
  secondary?: ReactNode;
}) {
  const { t } = useTranslation();
  const { data: models } = useModels();
  const enabledModels = (models ?? []).filter((m) => m.enabled);
  const createMut = usePrincipalCreate();
  const updateMut = usePrincipalUpdate();
  const pictureMut = usePrincipalAvatarSet();
  const [name, setName] = useState(
    () => NAME_IDEAS.find((n) => !takenNames.includes(n)) ?? "",
  );
  // A preset picked at random until the person picks another.
  const [startingAvatar] = useState(() => randomAvatarPreset().value);
  const [avatar, setAvatar] = useState(startingAvatar);
  const [advanced, setAdvanced] = useState(false);
  const [description, setDescription] = useState("");
  const [chosenModel, setModel] = useState(modelId ?? "");
  // A seed (ADR-060) to grow from: a `.seed.toml` downloaded from PekoHub.
  const [seed, setSeed] = useState<{ fileName: string; text: string } | null>(null);
  const [seedError, setSeedError] = useState<string | null>(null);
  // What the seed asks the new peko to set up on its first turn. It runs
  // commands on this computer, so the person agrees to the steps first.
  const [setupSteps, setSetupSteps] = useState<string[]>([]);
  const [seedFiles, setSeedFiles] = useState<SeedFile[]>([]);
  // Shell commands the seed runs before the peko's first turn, and
  // whether they are all there is to its setup (no model used).
  const [seedCommands, setSeedCommands] = useState<SeedCommand[]>([]);
  const [commandsFinish, setCommandsFinish] = useState(false);
  const [setupAccepted, setSetupAccepted] = useState(false);
  // PekoHub's starter seeds. None when the hub can't be reached: the form
  // then offers a blank peko and a seed file, as it does offline.
  const [starters, setStarters] = useState<StarterSeed[]>([]);
  const [starter, setStarter] = useState<string | null>(null);
  const [starterBusy, setStarterBusy] = useState<string | null>(null);
  const [starterError, setStarterError] = useState(false);
  const [avatarChosen, setAvatarChosen] = useState(false);
  // A picture of the person's own, cropped here, set once the peko exists.
  const [upload, setUpload] = useState<CroppedPicture | null>(null);
  useEffect(() => {
    let gone = false;
    listStarterSeeds().then(
      (found) => {
        if (!gone) setStarters(found);
      },
      () => {},
    );
    return () => {
      gone = true;
    };
  }, []);
  const model = chosenModel || enabledModels[0]?.id || "";

  const trimmed = name.trim();
  const nameOk = isValidPrincipalName(trimmed) && !takenNames.includes(trimmed);
  const busy = createMut.isPending || updateMut.isPending || pictureMut.isPending;

  async function chooseSeed(file: File | undefined) {
    setSeedError(null);
    if (!file) return;
    if (file.size > 64 * 1024) {
      setSeedError(t("peko.new.seedTooBig"));
      return;
    }
    if (await takeSeed(file.name, await file.text())) {
      setStarter(null);
      setAdvanced(true);
    }
  }

  /**
   * Take `text` as the seed to grow from. Answers whether it brings setup
   * steps or files, or null, with the reason shown, when it can't be used.
   */
  async function takeSeed(fileName: string, text: string): Promise<{ brings: boolean } | null> {
    if (!/^\s*name\s*=/m.test(text)) {
      setSeedError(t("peko.new.seedInvalid"));
      return null;
    }
    let steps: string[];
    let files: SeedFile[];
    let commands: SeedCommand[];
    let finish: boolean;
    try {
      const contents = await seedContents(text);
      ({ steps, files } = contents);
      commands = contents.commands ?? [];
      finish = contents.commandsFinish ?? false;
    } catch (e) {
      setSeedError(e instanceof Error ? e.message : String(e));
      return null;
    }
    setSeed({ fileName, text });
    setSetupSteps(steps);
    setSeedFiles(files);
    setSeedCommands(commands);
    setCommandsFinish(finish);
    setSetupAccepted(false);
    return { brings: steps.length > 0 || files.length > 0 || commands.length > 0 };
  }

  /** Start from one of PekoHub's starter seeds: fetch its text and use it like a chosen file. */
  async function chooseStarter(picked: StarterSeed) {
    setSeedError(null);
    setStarterError(false);
    setStarterBusy(picked.name);
    try {
      const text = await starterSeedText(picked.name);
      const taken = await takeSeed(`${picked.name}.seed.toml`, text);
      // A seed that can't be used, or that would set something up or
      // write files, is shown under Advanced.
      if (!taken || taken.brings) setAdvanced(true);
      if (!taken) return;
      setStarter(picked.name);
      // The seed's own avatar, unless the person already picked one.
      if (picked.avatar && !avatarChosen) setAvatar(picked.avatar);
    } catch {
      setStarterError(true);
    } finally {
      setStarterBusy(null);
    }
  }

  function removeSeed() {
    if (starter && !avatarChosen) setAvatar(startingAvatar);
    setStarter(null);
    setStarterError(false);
    setSeed(null);
    setSetupSteps([]);
    setSeedFiles([]);
    setSeedCommands([]);
    setCommandsFinish(false);
    setSetupAccepted(false);
  }

  const bringsSomething =
    setupSteps.length > 0 || seedFiles.length > 0 || seedCommands.length > 0;
  const needsAccept = bringsSomething && !setupAccepted;

  async function create() {
    try {
      await createMut.mutateAsync({
        name: trimmed,
        modelId: model,
        ...(description.trim() && { description: description.trim() }),
        ...(seed && { seed: seed.text }),
        ...(seed && bringsSomething && setupAccepted && { acceptSetup: true }),
      });
      if (upload) await pictureMut.mutateAsync({ name: trimmed, image: upload.image });
      else if (avatar) await updateMut.mutateAsync({ name: trimmed, avatar });
      onCreated(trimmed);
    } catch {
      // Rendered below.
    }
  }

  const failure = createMut.error ?? updateMut.error ?? pictureMut.error;
  const failureText = failure instanceof Error ? failure.message : failure ? String(failure) : null;

  if (models && !model) {
    return (
      <div className="space-y-4">
        <p className="note-warn text-xs" data-testid="new-peko-no-model">
          {t("peko.new.noModel")}
        </p>
        {secondary && <div className="flex justify-end">{secondary}</div>}
      </div>
    );
  }

  const pickedStarter = starters.find((s) => s.name === starter);

  return (
    <div className="space-y-4">
      {starters.length > 0 && (
        <div data-testid="new-peko-starters">
          <span className="field-label mb-1.5 block">{t("peko.new.startFrom")}</span>
          <div className="flex flex-wrap gap-1.5" role="group" aria-label={t("peko.new.startFrom")}>
            <StarterChip
              label={t("peko.new.startBlank")}
              pressed={!seed}
              disabled={busy || starterBusy !== null}
              onClick={removeSeed}
            />
            {starters.map((s) => (
              <StarterChip
                key={s.name}
                avatar={s.avatar}
                label={s.displayName}
                pressed={starter === s.name}
                loading={starterBusy === s.name}
                disabled={busy || starterBusy !== null}
                onClick={() => void chooseStarter(s)}
              />
            ))}
          </div>
          {pickedStarter?.description && (
            <p className="mt-1.5 text-xs text-fg-muted" data-testid="new-peko-starter-about">
              {pickedStarter.description}
            </p>
          )}
          {starterError && (
            <p className="mt-1.5 text-2xs text-danger">{t("peko.new.starterFailed")}</p>
          )}
        </div>
      )}

      <div className="flex items-center gap-4">
        <PekoAvatar
          peko={pekoIdentity({ name: trimmed || "?", avatar })}
          picture={upload?.dataUrl}
          size="lg"
        />
        <label className="block flex-1">
          <span className="field-label mb-1.5 block">{t("common.name")}</span>
          <input
            value={name}
            onChange={(e) => setName(e.target.value)}
            autoCapitalize="off"
            autoCorrect="off"
            spellCheck={false}
            disabled={busy}
            aria-invalid={trimmed.length > 0 && !nameOk}
            className="input"
          />
          {trimmed.length > 0 && !nameOk && (
            <span className="mt-1 block text-2xs text-danger">
              {takenNames.includes(trimmed)
                ? t("peko.new.nameTaken")
                : t("peko.new.nameInvalid")}
            </span>
          )}
        </label>
      </div>

      <div>
        <span className="field-label mb-1.5 block">{t("peko.new.avatar")}</span>
        <AvatarPicker
          value={avatar}
          label={t("peko.new.avatar")}
          disabled={busy}
          onPick={(value) => {
            setAvatar(value);
            setUpload(null);
            setAvatarChosen(true);
          }}
          uploaded={upload?.dataUrl}
          onUpload={(picture) => {
            setUpload(picture);
            setAvatarChosen(true);
          }}
        />
      </div>

      <Disclosure open={advanced} onToggle={() => setAdvanced((a) => !a)} label={t("common.advanced")}>
        <div>
          <span className="field-label mb-1.5 block">{t("peko.new.seedLabel")}</span>
          {seed ? (
            <div className="flex items-center justify-between rounded-lg border border-line bg-surface-sunken px-3 py-2 text-xs">
              <span className="truncate font-mono text-fg-soft" data-testid="new-peko-seed">
                {seed.fileName}
              </span>
              <button
                type="button"
                onClick={removeSeed}
                className="ml-2 text-fg-subtle hover:text-fg-soft"
              >
                {t("common.remove")}
              </button>
            </div>
          ) : (
            <label className="inline-flex cursor-pointer items-center gap-1.5 rounded-lg border border-dashed border-line px-3 py-2 text-xs text-fg-muted hover:border-brand hover:text-fg-soft">
              {t("peko.new.chooseSeed")}
              <input
                type="file"
                accept=".toml,text/plain,application/toml"
                className="sr-only"
                aria-label={t("peko.new.seedFile")}
                onChange={(e) => void chooseSeed(e.target.files?.[0])}
              />
            </label>
          )}
          <span className="mt-1 block text-2xs text-fg-subtle">
            {t("peko.new.seedHint")}
          </span>
          {seedError && <span className="mt-1 block text-2xs text-danger">{seedError}</span>}
          {bringsSomething && (
            <div
              className="mt-2 space-y-2 rounded-lg border border-warn/25 bg-warn-soft p-3 text-xs text-warn"
              data-testid="new-peko-setup"
            >
              {seedCommands.length > 0 && (
                <>
                  <p className="font-medium">
                    {t("peko.new.commandsTitle", { name: trimmed || t("peko.new.fallbackName") })}
                  </p>
                  <ol className="list-decimal space-y-2 pl-5">
                    {seedCommands.map((command, index) => (
                      <li key={index} data-testid="new-peko-seed-command">
                        <span className="break-words font-medium">{command.name}</span>
                        <span className="block">
                          {command.here !== null
                            ? t("peko.new.commandHere", { shell: command.shell })
                            : t("peko.new.commandNotHere")}
                        </span>
                        {command.here !== null && (
                          <pre className="mt-1 max-h-32 overflow-auto whitespace-pre-wrap break-words rounded bg-surface-sunken p-2 font-mono text-2xs text-fg-soft">
                            {command.here}
                          </pre>
                        )}
                        {command.elsewhere !== null && (
                          <>
                            <span className="mt-1 block">
                              {t("peko.new.commandElsewhere", { shell: command.otherShell })}
                            </span>
                            <pre className="mt-1 max-h-32 overflow-auto whitespace-pre-wrap break-words rounded bg-surface-sunken p-2 font-mono text-2xs text-fg-soft">
                              {command.elsewhere}
                            </pre>
                          </>
                        )}
                        {command.secrets.length > 0 && (
                          <span className="mt-1 block">
                            {t("peko.new.commandSecrets", { names: command.secrets.join(", ") })}
                          </span>
                        )}
                      </li>
                    ))}
                  </ol>
                  <p>
                    {t("peko.new.commandsWarning")}{" "}
                    {commandsFinish
                      ? t("peko.new.commandsFinish", { name: trimmed || t("peko.new.fallbackName") })
                      : t("peko.new.commandsContinue", { name: trimmed || t("peko.new.fallbackName") })}
                  </p>
                </>
              )}
              {setupSteps.length > 0 && (
                <>
                  <p className="font-medium">
                    {t("peko.new.setupTitle", { name: trimmed || t("peko.new.fallbackName") })}
                  </p>
                  <ol className="list-decimal space-y-1 pl-5">
                    {setupSteps.map((step, index) => (
                      <li key={index} className="break-words" data-testid="new-peko-setup-step">
                        {step}
                      </li>
                    ))}
                  </ol>
                  <p>{t("peko.new.setupWarning")}</p>
                </>
              )}
              {seedFiles.length > 0 && (
                <>
                  <p className="font-medium">
                    {t("peko.new.filesTitle", { name: trimmed || t("peko.new.fallbackName") })}
                  </p>
                  <ul className="space-y-1.5">
                    {seedFiles.map((file) => (
                      <li key={file.path} data-testid="new-peko-seed-file">
                        <span className="break-all font-mono">{file.path}</span>
                        {file.content !== null && (
                          <>
                            <span className="block">{t("peko.new.fileRuns")}</span>
                            <pre className="mt-1 max-h-32 overflow-auto whitespace-pre-wrap break-words rounded bg-surface-sunken p-2 font-mono text-2xs text-fg-soft">
                              {file.content}
                            </pre>
                          </>
                        )}
                      </li>
                    ))}
                  </ul>
                </>
              )}
              <label className="flex cursor-pointer items-center gap-2 font-medium">
                <input
                  type="checkbox"
                  checked={setupAccepted}
                  disabled={busy}
                  onChange={(e) => setSetupAccepted(e.target.checked)}
                  data-testid="new-peko-setup-accept"
                />
                {t("peko.new.setupAccept", { name: trimmed || t("peko.new.fallbackName") })}
              </label>
            </div>
          )}
        </div>
        <label className="block">
          <span className="field-label mb-1.5 block">{t("peko.new.bio")}</span>
          <BioField
            value={description}
            onChange={setDescription}
            placeholder={t("peko.new.descriptionPlaceholder")}
          />
        </label>
        {enabledModels.length > 1 && (
          <label className="block">
            <span className="field-label mb-1.5 block">{t("common.model")}</span>
            <select
              value={model}
              onChange={(e) => setModel(e.target.value)}
              className="select"
            >
              {enabledModels.map((m) => (
                <option key={m.id} value={m.id}>
                  {m.displayName || m.id}
                </option>
              ))}
            </select>
          </label>
        )}
      </Disclosure>

      {failureText && (
        <div className="note-danger text-xs" data-testid="onboarding-create-error">
          {failureText}
        </div>
      )}

      <div className="flex items-center justify-between">
        {secondary ?? <span />}
        <PrimaryButton onClick={create} disabled={!nameOk || !model || busy || needsAccept}>
          {busy ? (
            <>
              <Loader2 className="h-4 w-4 animate-spin" />
              {t("peko.new.waking", { name: trimmed })}
            </>
          ) : (
            <>
              {t("peko.new.create", { name: trimmed || t("peko.new.fallbackName") })} <ArrowRight className="h-4 w-4" />
            </>
          )}
        </PrimaryButton>
      </div>
    </div>
  );
}

/** One choice of what to start from: blank, or a starter seed. */
function StarterChip({
  avatar,
  label,
  pressed,
  loading,
  disabled,
  onClick,
}: {
  avatar?: string | null;
  label: string;
  pressed: boolean;
  loading?: boolean;
  disabled?: boolean;
  onClick: () => void;
}) {
  return (
    <button
      type="button"
      onClick={onClick}
      disabled={disabled}
      aria-pressed={pressed}
      aria-busy={loading || undefined}
      className={[
        "inline-flex items-center gap-1.5 rounded-lg border px-2.5 py-1.5 text-xs transition-colors",
        pressed
          ? "border-brand bg-brand-soft text-fg"
          : "border-line text-fg-muted hover:border-brand hover:text-fg-soft",
      ].join(" ")}
    >
      {loading ? (
        <Loader2 className="h-3.5 w-3.5 animate-spin" />
      ) : (
        avatar && <AvatarGlyph avatar={avatar} />
      )}
      {label}
    </button>
  );
}

export function PrimaryButton({
  onClick,
  disabled,
  children,
}: {
  onClick: () => void;
  disabled?: boolean;
  children: React.ReactNode;
}) {
  return (
    <button
      type="button"
      onClick={onClick}
      disabled={disabled}
      className="btn-primary"
    >
      {children}
    </button>
  );
}

export function Disclosure({
  open,
  onToggle,
  label,
  children,
}: {
  open: boolean;
  onToggle: () => void;
  label: string;
  children: React.ReactNode;
}) {
  return (
    <div>
      <button
        type="button"
        onClick={onToggle}
        aria-expanded={open}
        className="inline-flex items-center gap-1 text-xs font-medium text-fg-muted hover:text-fg-soft"
      >
        <ChevronRight className={`h-3.5 w-3.5 transition-transform ${open ? "rotate-90" : ""}`} />
        {label}
      </button>
      {open && <div className="mt-2 space-y-3 border-l border-line pl-3">{children}</div>}
    </div>
  );
}
