import { expect, it, vi } from "vitest";
import {
  act,
  fireEvent,
  render,
  screen,
  waitFor,
  within,
} from "@testing-library/react";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { invoke } from "@tauri-apps/api/core";
import { ModHost, ModSettings } from "../components/Mods";
import { AttachmentView } from "../components/chat/Attachments";
import { installDeepLinkHandler, parseDeepLink } from "../lib/deepLink";

const source = 'kind = "theme"\nid = "clay"';
const link = "peko://install-mod?manifest=" + encodeURIComponent(source);
vi.mock("@tauri-apps/api/core", () => ({ invoke: vi.fn() }));
vi.mock("@tauri-apps/api/event", () => ({ listen: async () => () => {} }));
vi.mock("@tauri-apps/plugin-deep-link", () => ({
  getCurrent: async () => [link],
}));

it("takes a single, bounded manifest, never a download URL", () => {
  expect(parseDeepLink(link)).toEqual({
    kind: "install-mod",
    manifest: source,
  });
  for (const invalid of [
    link + "&manifest=other",
    link + "#x",
    "peko://install-mod?url=https://other",
    link + "a".repeat(1024),
  ]) {
    expect(parseDeepLink(invalid)).toBeNull();
  }
});

it("launch and attachments only preview, then the reader can install, disable and remove", async () => {
  const theme = {
    kind: "theme",
    id: "clay",
    version: 1,
    name: "Clay",
    light: "#99422a",
    dark: "#ffb694",
    tint: 9,
  };
  let installed = false;
  let active: string | null = null;
  vi.mocked(invoke).mockImplementation(async (command, args) => {
    if (command === "attachment_theme") return source;
    if (command === "mod_preview") return theme;
    if (command === "mod_install") {
      installed = true;
      active = theme.id;
    }
    if (command === "mod_select") active = (args as { id: string | null }).id;
    if (command === "mod_remove") {
      installed = false;
      active = null;
    }
    return { installed: installed ? [theme] : [], active, broken: [] };
  });
  HTMLDialogElement.prototype.showModal ??= function () {
    this.open = true;
  };
  HTMLDialogElement.prototype.close ??= function () {
    this.open = false;
  };
  const client = new QueryClient();
  render(
    <QueryClientProvider client={client}>
      <ModHost />
      <ModSettings />
      <AttachmentView
        attachment={{
          name: "mod.toml",
          path: "/tmp/mod.toml",
          mime: "text/plain",
          size: 100,
        }}
      />
    </QueryClientProvider>,
  );
  await act(async () => {
    await installDeepLinkHandler();
  });
  const prompt = within(await screen.findByRole("dialog"));
  await prompt.findByText("Install and use");
  expect(installed).toBe(false);
  fireEvent.click(prompt.getByText("Cancel"));
  await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
  expect(installed).toBe(false);
  fireEvent.click(screen.getByText("Preview theme"));
  await waitFor(() =>
    expect(screen.getByText("Install and use")).toBeEnabled(),
  );
  fireEvent.click(screen.getByText("Install and use"));
  await waitFor(() =>
    expect(invoke).toHaveBeenCalledWith("mod_install", { manifest: source }),
  );
  await waitFor(() =>
    expect(document.documentElement.dataset.mod).toBe("clay"),
  );
  fireEvent.click(screen.getByText("Preview theme"));
  const replacement = within(await screen.findByRole("dialog"));
  await replacement.findByText("Replace and use");
  expect(replacement.getByText(/v1 → v1/)).toBeInTheDocument();
  fireEvent.click(replacement.getByText("Cancel"));
  expect(vi.mocked(invoke).mock.calls.filter(([cmd]) => cmd === "mod_install")).toHaveLength(1);
  fireEvent.click(await screen.findByText("Turn off"));
  await waitFor(() =>
    expect(document.documentElement.dataset.mod).toBeUndefined(),
  );
  fireEvent.click(await screen.findByText("Use"));
  await screen.findByText("Turn off");
  fireEvent.click(screen.getByText("Remove"));
  await waitFor(() => expect(screen.queryByText("Remove")).toBeNull());
  expect(document.documentElement.dataset.mod).toBeUndefined();
});
