// Tests for the principal profile modal's ADR-covered surfaces:
//   • share link uses the canonical `/peko/{owner}/{name}` form
//   • registration changes go through `principalRegister`; an
//     `[exposure_conflict]` rejection renders the dedicated
//     one-online-copy alert with the tag stripped
//   • `.peko` export panel: key warning, validated path input,
//     principalExport payload, success echo

import { describe, it, expect, vi, beforeEach } from "vitest";
import { render, screen, fireEvent, waitFor } from "@testing-library/react";

const navigateMock = vi.fn();
vi.mock("@tanstack/react-router", () => ({
  useNavigate: () => navigateMock,
}));

// The share link comes from the backend (`peko_share_link`): the hub the
// runtime is registered with, and the owner's handle there.
const shareLinkState: { data: string | null } = { data: "https://pekohub.ai/peko/alice/helper" };
vi.mock("@tanstack/react-query", () => ({
  useQueryClient: () => ({ invalidateQueries: vi.fn() }),
  useQuery: (opts: { enabled?: boolean }) => ({ data: opts.enabled ? shareLinkState.data : undefined }),
}));

interface MutState {
  error: unknown;
  isPending: boolean;
  mutate: ReturnType<typeof vi.fn>;
  reset: ReturnType<typeof vi.fn>;
}

function idleMut(): MutState {
  return { error: null, isPending: false, mutate: vi.fn(), reset: vi.fn() };
}

const principalState: { data: unknown; isLoading: boolean } = {
  data: undefined,
  isLoading: false,
};
const updateState: MutState = idleMut();
const removeState: MutState = idleMut();
const exportState: MutState = idleMut();
const linkedAccountState: { data: { id: string; name: string | null } | null } = {
  data: null,
};
const youState: { name: string; handle: string | null } = { name: "Mei", handle: null };

vi.mock("../hooks/usePrincipals", () => ({
  usePrincipal: () => principalState,
  usePrincipalUpdate: () => updateState,
  usePrincipalAvatarSet: () => idleMut(),
  usePrincipalRemove: () => removeState,
  usePrincipalExport: () => exportState,
  useLocalUserAccount: () => linkedAccountState,
  useYou: () => youState,
}));

vi.mock("../hooks/usePrincipalStatus", () => ({
  usePrincipalStatus: () => ({ data: { status: "online" }, isLoading: false }),
  statusBadge: (s: string) => ({ label: s, color: "text-emerald-500" }),
}));

const modelsState: { data: unknown[] } = { data: [] };
vi.mock("../hooks/useModels", () => ({
  useModels: () => ({ data: modelsState.data, isLoading: false }),
}));

vi.mock("../hooks/useSettings", () => ({
  useSettings: () => ({
    data: [{ key: "pekohub.base_url", value: "https://pekohub.org" }],
  }),
}));

const principalRegisterMock = vi.fn();
const principalRenameMock = vi.fn();
vi.mock("../lib/api", () => ({
  principalRename: (...args: unknown[]) => principalRenameMock(...args),
  principalSetStatus: vi.fn(),
  principalMintInvite: vi.fn(),
  principalRevokeInvite: vi.fn(),
  principalRegister: (...args: unknown[]) => principalRegisterMock(...args),
  pekoShareLink: vi.fn(),
  DEFAULT_HUB_URL: "https://api.pekohub.ai",
  configuredHubUrl: () => "https://api.pekohub.ai",
}));

// The usage panel has its own tests (UsagePanel.test.tsx); here it
// shows only the preferred model it is handed.
vi.mock("../components/peko/UsagePanel", () => ({
  default: ({ modelField }: { modelField?: React.ReactNode }) => modelField ?? null,
}));
// So has the sharing panel (SharingPanel.test.tsx).
vi.mock("../components/peko/SharingPanel", () => ({ default: () => null }));

import PrincipalProfileModal from "../components/modals/PrincipalProfileModal";

/** Edit, pick a registration, Save; the config update succeeds. */
function saveRegistration(value: string) {
  updateState.mutate.mockImplementation(
    (_payload: unknown, opts?: { onSuccess?: () => void }) => opts?.onSuccess?.(),
  );
  fireEvent.click(screen.getByTitle("Edit"));
  fireEvent.change(screen.getByLabelText("PekoHub"), { target: { value } });
  fireEvent.click(screen.getByRole("button", { name: "Save" }));
}

const LOCAL_PUBLIC = {
  name: "helper",
  exposure: "public",
  status: "online",
  description: "personal assistant",
  preferredModelId: null,
  owner: "user:local",
  runtimeId: "local",
};

function renderModal(principal: unknown = LOCAL_PUBLIC) {
  principalState.data = principal;
  return render(
    <PrincipalProfileModal
      open
      principalName="helper"
      onClose={vi.fn()}
    />,
  );
}

/** The profile, opened on the owner's view (usage, sharing, links, export, removal). */
function renderManage(principal: unknown = LOCAL_PUBLIC) {
  const view = renderModal(principal);
  fireEvent.click(screen.getByTestId("manage-peko"));
  return view;
}

describe("PrincipalProfileModal", () => {
  beforeEach(() => {
    navigateMock.mockReset();
    principalRegisterMock.mockReset();
    principalRenameMock.mockReset();
    principalState.data = undefined;
    principalState.isLoading = false;
    linkedAccountState.data = null;
    youState.name = "Mei";
    youState.handle = null;
    for (const s of [updateState, removeState, exportState]) {
      s.error = null;
      s.isPending = false;
      s.mutate.mockReset();
      s.reset.mockReset();
    }
  });

  it("shows the share link the hub gives, and none when there is none", () => {
    shareLinkState.data = "https://pekohub.ai/peko/alice/helper";
    const { unmount } = renderManage();
    expect(screen.getByText("https://pekohub.ai/peko/alice/helper")).toBeInTheDocument();
    unmount();
    // Not registered, or the hub doesn't know it: no link rather than a wrong one.
    shareLinkState.data = null;
    renderManage();
    expect(screen.queryByText(/\/peko\//)).toBeNull();
    shareLinkState.data = "https://pekohub.ai/peko/alice/helper";
  });

  // Runtime ADR-142 D7: the name people see is edited with the profile;
  // the handle stays.
  it("saves a display name with the profile, and shows the handle beside it", () => {
    updateState.mutate.mockImplementation(
      (_payload: unknown, opts?: { onSuccess?: () => void }) => opts?.onSuccess?.(),
    );
    renderModal();
    expect(screen.queryByTestId("peko-handle")).toBeNull();
    fireEvent.click(screen.getByTitle("Edit"));
    const field = screen.getByTestId("principal-name-input");
    expect(field).toHaveValue("");
    expect(field).toHaveAttribute("placeholder", "helper");
    fireEvent.change(field, { target: { value: "  Helper Bot " } });
    fireEvent.click(screen.getByRole("button", { name: "Save" }));
    const payload = updateState.mutate.mock.calls[0][0] as { name: string; displayName?: string };
    expect(payload).toMatchObject({ name: "helper", displayName: "Helper Bot" });
    expect(principalRenameMock).not.toHaveBeenCalled();
    expect(navigateMock).not.toHaveBeenCalled();
  });

  it("titles a peko by its display name, and sends none when it is unchanged", () => {
    updateState.mutate.mockImplementation(
      (_payload: unknown, opts?: { onSuccess?: () => void }) => opts?.onSuccess?.(),
    );
    renderModal({ ...LOCAL_PUBLIC, displayName: "Helper Bot" });
    expect(screen.getByRole("heading", { name: "Helper Bot" })).toBeInTheDocument();
    expect(screen.getByTestId("peko-handle")).toHaveTextContent("@helper");
    fireEvent.click(screen.getByTitle("Edit"));
    expect(screen.getByTestId("principal-name-input")).toHaveValue("Helper Bot");
    fireEvent.click(screen.getByRole("button", { name: "Save" }));
    expect(
      (updateState.mutate.mock.calls[0][0] as { displayName?: string }).displayName,
    ).toBeUndefined();
  });

  // Runtime ADR-142: a new handle is in the danger zone, typed and confirmed.
  it("changes the handle only from the danger zone, once the old one is typed", async () => {
    principalRenameMock.mockResolvedValue({});
    renderManage();
    fireEvent.click(screen.getByTestId("change-handle"));
    expect(screen.getByText(/the old address stops working/)).toBeInTheDocument();
    fireEvent.change(screen.getByTestId("principal-handle-input"), { target: { value: "ada" } });
    const confirm = screen.getByTestId("confirm-change-handle");
    expect(confirm).toBeDisabled();
    fireEvent.change(screen.getByTestId("principal-handle-confirm"), { target: { value: "helpe" } });
    expect(confirm).toBeDisabled();
    fireEvent.change(screen.getByTestId("principal-handle-confirm"), { target: { value: "helper" } });
    expect(confirm).toBeEnabled();
    fireEvent.click(confirm);
    await waitFor(() =>
      expect(navigateMock).toHaveBeenCalledWith({ to: "/chat/$pekoName", params: { pekoName: "ada" } }),
    );
    expect(principalRenameMock).toHaveBeenCalledWith("helper", "ada");
    expect(updateState.mutate).not.toHaveBeenCalled();
  });

  it("says why a handle can't change, and changes nothing", async () => {
    renderManage();
    fireEvent.click(screen.getByTestId("change-handle"));
    fireEvent.change(screen.getByTestId("principal-handle-confirm"), { target: { value: "helper" } });
    fireEvent.change(screen.getByTestId("principal-handle-input"), { target: { value: "not a handle" } });
    fireEvent.click(screen.getByTestId("confirm-change-handle"));
    expect(await screen.findByText("A handle is 1 to 64 letters, digits, - or _.")).toBeInTheDocument();
    expect(principalRenameMock).not.toHaveBeenCalled();

    principalRenameMock.mockRejectedValue("[busy] helper is working; rename it once it has finished");
    fireEvent.change(screen.getByTestId("principal-handle-input"), { target: { value: "ada" } });
    fireEvent.click(screen.getByTestId("confirm-change-handle"));
    expect(await screen.findByText("It is working. Try again when it is done.")).toBeInTheDocument();
    expect(navigateMock).not.toHaveBeenCalled();
  });

  it("saves a registration change through principalRegister, not the config update", async () => {
    principalRegisterMock.mockResolvedValue({});
    renderModal();
    saveRegistration("private");
    await waitFor(() =>
      expect(principalRegisterMock).toHaveBeenCalledWith({
        name: "helper",
        registration: "private",
        runtimeId: "local",
      }),
    );
    const payload = updateState.mutate.mock.calls[0][0] as Record<string, unknown>;
    expect(payload).not.toHaveProperty("exposure");
  });

  it("renders the dedicated one-online-copy alert when registration rejects with [exposure_conflict]", async () => {
    principalRegisterMock.mockRejectedValue(
      new Error("[exposure_conflict] conflictingInstanceId: hub:hub.example.com"),
    );
    renderModal();
    saveRegistration("private");
    const alert = await screen.findByTestId("exposure-conflict");
    expect(alert).toHaveTextContent(/already registered from another computer/i);
    // The tag is stripped; the hub's detail rides along.
    expect(alert).toHaveTextContent("conflictingInstanceId: hub:hub.example.com");
    expect(alert.textContent).not.toContain("[exposure_conflict]");
  });

  it("renders a generic error box for non-conflict update failures", () => {
    updateState.error = new Error("daemon unreachable");
    renderModal();
    expect(screen.queryByTestId("exposure-conflict")).toBeNull();
    expect(screen.getByText("daemon unreachable")).toBeInTheDocument();
  });

  it("export panel warns about private keys and defaults to ~/.peko/exports/<name>.peko", () => {
    renderManage();
    expect(screen.getByText(/private keys/i)).toBeInTheDocument();
    const input = screen.getByLabelText(/destination path/i) as HTMLInputElement;
    expect(input.value).toBe("~/.peko/exports/helper.peko");
  });

  it("export calls principalExport with {name, output} and echoes the path on success", () => {
    exportState.mutate.mockImplementation(
      (_vars: unknown, opts?: { onSuccess?: () => void }) => opts?.onSuccess?.(),
    );
    renderManage();
    fireEvent.click(screen.getByTestId("export-peko-submit"));
    expect(exportState.mutate).toHaveBeenCalledWith(
      { name: "helper", output: "~/.peko/exports/helper.peko" },
      expect.objectContaining({ onSuccess: expect.any(Function) }),
    );
    expect(screen.getByTestId("export-peko-success")).toHaveTextContent(
      "~/.peko/exports/helper.peko",
    );
  });

  it("blocks export when the destination does not end in .peko", () => {
    renderManage();
    const input = screen.getByLabelText(/destination path/i);
    fireEvent.change(input, { target: { value: "/tmp/helper.txt" } });
    expect(screen.getByText(/must end in/i)).toBeInTheDocument();
    const button = screen.getByTestId("export-peko-submit") as HTMLButtonElement;
    expect(button.disabled).toBe(true);
    fireEvent.click(button);
    expect(exportState.mutate).not.toHaveBeenCalled();
  });

  it("saves a picked avatar, and sends none when it is unchanged", () => {
    renderModal({ ...LOCAL_PUBLIC, avatar: "🐱" });
    fireEvent.click(screen.getByTitle("Edit"));
    fireEvent.click(screen.getByRole("button", { name: "Save" }));
    expect(updateState.mutate.mock.calls[0][0]).toMatchObject({ avatar: undefined });

    // The mocked update never succeeds, so the form stays open.
    fireEvent.click(screen.getByRole("button", { name: "Use Hedgehog" }));
    fireEvent.click(screen.getByRole("button", { name: "Save" }));
    expect(updateState.mutate.mock.calls[1][0]).toMatchObject({ avatar: "garden:hedgehog" });
  });

  it("clears the avatar with an empty value", () => {
    renderModal({ ...LOCAL_PUBLIC, avatar: "🐱" });
    fireEvent.click(screen.getByTitle("Edit"));
    fireEvent.click(screen.getByRole("button", { name: "Clear" }));
    fireEvent.click(screen.getByRole("button", { name: "Save" }));
    expect(updateState.mutate.mock.calls[0][0]).toMatchObject({ avatar: "" });
  });

  it("saves a bio of several lines, clears it with an empty one, and stops at 300 characters", () => {
    renderModal();
    fireEvent.click(screen.getByTitle("Edit"));
    const bio = screen.getByLabelText("Bio");
    fireEvent.change(bio, { target: { value: "Reads papers.\nKeeps notes." } });
    fireEvent.click(screen.getByRole("button", { name: "Save" }));
    expect(updateState.mutate.mock.calls[0][0]).toMatchObject({
      description: "Reads papers.\nKeeps notes.",
    });

    fireEvent.change(bio, { target: { value: "   " } });
    fireEvent.click(screen.getByRole("button", { name: "Save" }));
    expect(updateState.mutate.mock.calls[1][0]).toMatchObject({ description: "" });

    fireEvent.change(bio, { target: { value: "猫".repeat(305) } });
    expect([...(bio as HTMLTextAreaElement).value]).toHaveLength(300);
    expect(screen.getByTestId("bio-count")).toHaveTextContent("300/300");
  });

  it("edit mode uses peko copy for the description placeholder", () => {
    renderModal();
    fireEvent.click(screen.getByTitle("Edit"));
    expect(
      screen.getByPlaceholderText("What this peko does"),
    ).toBeInTheDocument();
  });

  it("puts Remove in a Danger zone with one confirmation", () => {
    const onClose = vi.fn();
    const onRemoved = vi.fn();
    principalState.data = LOCAL_PUBLIC;
    removeState.mutate.mockImplementation(
      (_vars: unknown, opts?: { onSuccess?: () => void }) => opts?.onSuccess?.(),
    );
    render(
      <PrincipalProfileModal open principalName="helper" onClose={onClose} onRemoved={onRemoved} />,
    );
    fireEvent.click(screen.getByTestId("manage-peko"));
    // No Activity page any more; one footer, no stray cancel buttons.
    expect(screen.queryByRole("button", { name: /activity/i })).toBeNull();
    expect(screen.queryByRole("button", { name: /cancel/i })).toBeNull();

    fireEvent.click(screen.getByRole("button", { name: "Remove…" }));
    expect(screen.getByText(/cannot be undone/i)).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Keep helper" }));
    expect(screen.queryByText(/cannot be undone/i)).toBeNull();
    expect(removeState.mutate).not.toHaveBeenCalled();

    fireEvent.click(screen.getByRole("button", { name: "Remove…" }));
    fireEvent.click(screen.getByTestId("confirm-remove-peko"));
    expect(removeState.mutate).toHaveBeenCalledWith({ name: "helper" }, expect.any(Object));
    expect(onRemoved).toHaveBeenCalled();
    expect(onClose).toHaveBeenCalled();
  });

  it("names the owner by their name and hides the runtime of a local peko", () => {
    renderModal();
    const owner = screen.getByText("Owner").parentElement!;
    expect(owner).toHaveTextContent("Mei");
    expect(owner).not.toHaveTextContent("You");
    expect(screen.queryByText("Runtime")).toBeNull();
    expect(screen.getByRole("button", { name: "Edit" })).toBeInTheDocument();
  });

  it("names the linked PekoHub account, under either of the person's addresses", () => {
    const id = "0b6c7a4e-0000-4000-8000-000000000000";
    linkedAccountState.data = { id, name: "Alice" };
    youState.name = "Alice";
    youState.handle = "alice";
    for (const address of ["user:local", `user:hub:${id}`]) {
      const { unmount } = renderModal({ ...LOCAL_PUBLIC, owner: address });
      const owner = screen.getByText("Owner").parentElement!;
      expect(owner).toHaveTextContent("Alice (@alice)");
      unmount();
    }
  });

  it("shows someone else's address as the owner, not \"You\"", () => {
    linkedAccountState.data = { id: "0b6c7a4e-0000-4000-8000-000000000000", name: "Alice" };
    renderModal({ ...LOCAL_PUBLIC, owner: "user:hub:9a2f0000-0000-4000-8000-000000000000" });
    const owner = screen.getByText("Owner").parentElement!;
    expect(owner).toHaveTextContent("user:hub:9a2f0000-0000-4000-8000-000000000000");
    expect(owner).not.toHaveTextContent("Mei");
    // Usage, sharing and removal are the owner's.
    expect(screen.queryByTestId("manage-peko")).toBeNull();
  });

  it("keeps usage, sharing, export and removal behind the owner's button", () => {
    renderModal();
    expect(screen.queryByText(/private keys/i)).toBeNull();
    expect(screen.queryByRole("button", { name: "Remove…" })).toBeNull();
    fireEvent.click(screen.getByTestId("manage-peko"));
    expect(screen.getByText(/private keys/i)).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Remove…" })).toBeInTheDocument();
    expect(screen.queryByText("Owner")).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: "Back" }));
    expect(screen.getByText("Owner")).toBeInTheDocument();
  });

  it("picks the preferred model in the usage settings, saved as it is picked", () => {
    modelsState.data = [
      { id: "fast", displayName: "Fast model", enabled: true },
      { id: "slow", displayName: "Slow model", enabled: true },
    ];
    try {
      renderManage({ ...LOCAL_PUBLIC, preferredModelId: "fast" });
      const select = screen.getByLabelText("Preferred model") as HTMLSelectElement;
      expect(select.value).toBe("fast");
      fireEvent.change(select, { target: { value: "slow" } });
      expect(updateState.mutate).toHaveBeenCalledWith({ name: "helper", preferredModelId: "slow" });
      // The edit form no longer asks for it.
      fireEvent.click(screen.getByRole("button", { name: "Back" }));
      fireEvent.click(screen.getByTitle("Edit"));
      expect(screen.queryByLabelText("Preferred model")).toBeNull();
    } finally {
      modelsState.data = [];
    }
  });

  it("opens on the owner's view from the usage meter", () => {
    principalState.data = LOCAL_PUBLIC;
    render(<PrincipalProfileModal open principalName="helper" onClose={vi.fn()} focus="usage" />);
    expect(screen.getByText(/private keys/i)).toBeInTheDocument();
  });

  it("fills the edit form with the peko as it is, each time it opens", () => {
    const withAll = { ...LOCAL_PUBLIC, avatar: "garden:hedgehog", exposure: "private", hubId: "h1" };
    principalState.data = withAll;
    const { rerender } = render(
      <PrincipalProfileModal open principalName="helper" onClose={vi.fn()} />,
    );
    for (let round = 0; round < 2; round++) {
      fireEvent.click(screen.getByTitle("Edit"));
      expect(screen.getByLabelText("Bio")).toHaveValue("personal assistant");
      expect(screen.getByLabelText("Quick status")).toHaveValue("online");
      expect(screen.getByLabelText("PekoHub")).toHaveValue("private");
      expect(screen.getByRole("button", { name: "Use Hedgehog" })).toHaveAttribute(
        "aria-pressed",
        "true",
      );
      fireEvent.click(screen.getByRole("button", { name: "Cancel" }));
      // Closed and opened again: the form used to come back empty.
      rerender(<PrincipalProfileModal open={false} principalName="helper" onClose={vi.fn()} />);
      rerender(<PrincipalProfileModal open principalName="helper" onClose={vi.fn()} />);
    }
  });
});

