// Runtime ADR-111: your account's devices, in Settings.

import { describe, it, expect, vi, beforeEach } from "vitest";
import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";

const accountDevicesMock = vi.fn();
const deviceAddMock = vi.fn();
const deviceJoinMock = vi.fn();
const deviceRemoveMock = vi.fn();
const securityDecideMock = vi.fn();
const recoveryKeyMakeMock = vi.fn();
vi.mock("../lib/api", () => ({
  recoveryKeyMake: () => recoveryKeyMakeMock(),
  accountDevices: () => accountDevicesMock(),
  deviceAdd: () => deviceAddMock(),
  deviceJoin: (code: string) => deviceJoinMock(code),
  deviceRemove: (id: string) => deviceRemoveMock(id),
  securityDecide: (id: string, approve: boolean) => securityDecideMock(id, approve),
}));

import AccountDevices from "../components/AccountDevices";

const SVG = '<svg xmlns="http://www.w3.org/2000/svg"><rect width="1" height="1"/></svg>';
const desk = {
  id: "did:key:zDesk",
  kind: "computer" as const,
  name: "Desk",
  addedAt: new Date(Date.now() - 3 * 3600_000).toISOString(),
  addedBy: "did:key:zDesk",
  this: true,
};
const phone = {
  id: "did:key:zPhone",
  kind: "phone" as const,
  name: "Mira's iPhone",
  hubDeviceId: "dev_a1",
  addedAt: new Date().toISOString(),
  addedBy: "did:key:zDesk",
  this: false,
  lastSeen: new Date(Date.now() - 5 * 60_000).toISOString(),
};
const view = (over: Record<string, unknown> = {}) => ({
  account: "user:hub:alice",
  runtime: desk.id,
  onList: true,
  devices: [desk],
  security: [],
  ...over,
});

function renderCard() {
  const qc = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  return render(
    <QueryClientProvider client={qc}>
      <AccountDevices />
    </QueryClientProvider>,
  );
}

describe("AccountDevices", () => {
  beforeEach(() => {
    for (const m of [accountDevicesMock, deviceAddMock, deviceJoinMock, deviceRemoveMock, securityDecideMock]) {
      m.mockReset();
    }
  });

  it("shows how each other computer is reached (runtime ADR-125)", async () => {
    const laptop = { ...desk, id: "did:key:zLaptop", name: "Laptop", this: false, path: "direct" as const };
    const studio = { ...desk, id: "did:key:zStudio", name: "Studio", this: false, path: "waiting" as const };
    accountDevicesMock.mockResolvedValue(view({ devices: [desk, laptop, studio, phone] }));
    renderCard();
    expect(await screen.findByTestId("device-path-did:key:zLaptop")).toHaveTextContent("Direct");
    expect(screen.getByTestId("device-path-did:key:zStudio")).toHaveTextContent("Waiting for the same network");
    expect(screen.queryByTestId(`device-path-${desk.id}`)).toBeNull();
    expect(screen.queryByTestId(`device-path-${phone.id}`)).toBeNull();
  });

  it("lists the account's devices and shows a code that adds one", async () => {
    accountDevicesMock.mockResolvedValue(view());
    deviceAddMock.mockResolvedValue({ code: "K7DX-KQ7R-MTPZ", svg: SVG, expiresAt: new Date(Date.now() + 600_000).toISOString() });
    renderCard();
    expect(await screen.findByTestId(`device-${desk.id}`)).toHaveTextContent("Desk");
    expect(screen.getByTestId(`device-${desk.id}`)).toHaveTextContent("this computer");
    fireEvent.click(screen.getByTestId("account-devices-add"));
    expect(await screen.findByTestId("account-devices-code-text")).toHaveTextContent("K7DX-KQ7R-MTPZ");

    // The phone joins: the code goes away and says who joined.
    accountDevicesMock.mockResolvedValue(view({ devices: [desk, phone] }));
    await waitFor(() => expect(screen.getByTestId("account-devices-joined")).toHaveTextContent("Mira's iPhone"), {
      timeout: 4000,
    });
    expect(screen.queryByTestId("account-devices-code-shown")).toBeNull();
  });

  it("joins this computer with a code when it is not on the list yet", async () => {
    accountDevicesMock.mockResolvedValue(view({ onList: false }));
    deviceJoinMock.mockResolvedValue(view({ devices: [desk, phone] }));
    renderCard();
    const box = await screen.findByTestId("account-devices-code");
    expect(screen.queryByTestId("account-devices-add")).toBeNull();
    fireEvent.change(box, { target: { value: "k7dx-kq7r-mtpz" } });
    fireEvent.click(screen.getByTestId("account-devices-join-go"));
    await waitFor(() => expect(deviceJoinMock).toHaveBeenCalledWith("k7dx-kq7r-mtpz"));
  });

  it("removes a device after asking", async () => {
    accountDevicesMock.mockResolvedValue(view({ devices: [desk, phone] }));
    deviceRemoveMock.mockResolvedValue(view());
    renderCard();
    fireEvent.click(await screen.findByTestId(`device-remove-${phone.id}`));
    fireEvent.click(screen.getByTestId(`device-confirm-remove-${phone.id}`));
    await waitFor(() => expect(deviceRemoveMock).toHaveBeenCalledWith(phone.id));
    await waitFor(() => expect(screen.queryByTestId(`device-${phone.id}`)).toBeNull());
  });

  it("decides what waits about the account, once", async () => {
    const item = {
      id: "apr_keychange0123",
      kind: "key_change",
      summary: "PekoHub says ada has a new identity. Use it?",
      reason: "",
      createdAt: new Date().toISOString(),
    };
    accountDevicesMock.mockResolvedValue(view({ security: [item] }));
    securityDecideMock.mockResolvedValue("Kept ada's old identity.");
    renderCard();
    expect(await screen.findByTestId(`security-${item.id}`)).toHaveTextContent("ada has a new identity");
    fireEvent.click(screen.getByTestId(`security-deny-${item.id}`));
    await waitFor(() => expect(securityDecideMock).toHaveBeenCalledWith(item.id, false));
    expect(await screen.findByText("Kept ada's old identity.")).toBeInTheDocument();
  });

  // Runtime ADR-151 D3: the recovery key is no device row; it is made
  // here, shown once, and a device it added is kept or removed.
  it("makes a recovery key and shows it once", async () => {
    const key = {
      id: "did:key:zKey",
      kind: "recovery" as const,
      name: "Recovery key",
      addedAt: new Date().toISOString(),
      addedBy: desk.id,
      this: false,
    };
    accountDevicesMock.mockResolvedValue(view({ devices: [desk, key] }));
    recoveryKeyMakeMock.mockResolvedValue("ABCD-EFGH-JKMN-PQRS");
    renderCard();
    expect(await screen.findByTestId("recovery-key")).toHaveTextContent(/Making a new one replaces it/);
    expect(screen.queryByTestId(`device-${key.id}`)).toBeNull();
    fireEvent.click(screen.getByTestId("recovery-key-make"));
    expect(await screen.findByTestId("recovery-key-shown")).toHaveTextContent("ABCD-EFGH-JKMN-PQRS");
    fireEvent.click(screen.getByText("I've written it down"));
    expect(screen.queryByTestId("recovery-key-shown")).toBeNull();
  });

  it("asks whether to keep a device the recovery key added", async () => {
    const item = {
      id: "apr_recovery0123",
      kind: "recovery_used",
      summary: "Your recovery key added Laptop to your devices. Was it you?",
      reason: "",
      createdAt: new Date().toISOString(),
    };
    accountDevicesMock.mockResolvedValue(view({ security: [item] }));
    securityDecideMock.mockResolvedValue("Removed Laptop from your devices.");
    renderCard();
    expect(await screen.findByTestId(`security-${item.id}`)).toHaveTextContent("Your recovery key added a device");
    expect(screen.getByTestId(`security-approve-${item.id}`)).toHaveTextContent("Keep it");
    fireEvent.click(screen.getByTestId(`security-deny-${item.id}`));
    await waitFor(() => expect(securityDecideMock).toHaveBeenCalledWith(item.id, false));
  });

  // Runtime ADR-152 D4: a device removed on PekoHub's website is removed
  // from the list here too, or kept.
  it("asks whether to remove a device PekoHub's website removed", async () => {
    const item = {
      id: "apr_removal0123",
      kind: "device_removal",
      summary: "Laptop was removed on PekoHub. Remove it from your devices too?",
      reason: "",
      createdAt: new Date().toISOString(),
    };
    accountDevicesMock.mockResolvedValue(view({ security: [item] }));
    securityDecideMock.mockResolvedValue("Removed Laptop from your devices.");
    renderCard();
    const card = await screen.findByTestId(`security-${item.id}`);
    expect(card).toHaveTextContent("Removed on PekoHub's website");
    expect(card).toHaveTextContent("Laptop was removed on PekoHub");
    expect(screen.getByTestId(`security-approve-${item.id}`)).toHaveTextContent("Remove");
    expect(screen.getByTestId(`security-deny-${item.id}`)).toHaveTextContent("Keep it");
    fireEvent.click(screen.getByTestId(`security-approve-${item.id}`));
    await waitFor(() => expect(securityDecideMock).toHaveBeenCalledWith(item.id, true));
  });

  // Runtime ADR-152 D5: a device not seen for 30 days says so.
  it("notes a device not seen for 30 days", async () => {
    const quiet = { ...phone, id: "did:key:zOld", name: "Old laptop", kind: "computer" as const, lastSeen: new Date(Date.now() - 40 * 86_400_000).toISOString() };
    accountDevicesMock.mockResolvedValue(view({ devices: [desk, phone, quiet] }));
    renderCard();
    expect(await screen.findByTestId(`device-quiet-${quiet.id}`)).toHaveTextContent(/Not seen since/);
    expect(screen.queryByTestId(`device-quiet-${phone.id}`)).toBeNull();
    expect(screen.queryByTestId(`device-quiet-${desk.id}`)).toBeNull();
  });

  it("shows the account's code, and the codes a change asks you to compare (runtime ADR-112)", async () => {
    const item = {
      id: "apr_keychange0123",
      kind: "key_change",
      summary: "PekoHub says ada has a new identity. Use it?",
      reason: "",
      createdAt: new Date().toISOString(),
      code: "11111 22222 33333 44444 55555 66666",
      pinnedCode: "99999 88888 77777 66666 55555 44444",
    };
    accountDevicesMock.mockResolvedValue(
      view({ code: "62659 39535 75152 38949 74100 79799", security: [item] }),
    );
    renderCard();
    expect(await screen.findByTestId("account-code-value")).toHaveTextContent("62659 39535 75152 38949 74100 79799");
    expect(screen.getByTestId(`security-code-${item.id}-value`)).toHaveTextContent(item.code);
    expect(screen.getByTestId(`security-${item.id}`)).toHaveTextContent(item.pinnedCode);
    expect(screen.getByTestId(`security-${item.id}`)).toHaveTextContent(/Approve only if it matches/);
    // What waits comes before the devices.
    const order = screen.getByTestId("account-devices").innerHTML;
    expect(order.indexOf("account-security")).toBeLessThan(order.indexOf(`device-${desk.id}`));
  });

  it("shows no account code while this computer is not on the list", async () => {
    accountDevicesMock.mockResolvedValue(view({ onList: false, code: "12345 12345 12345 12345 12345 12345" }));
    renderCard();
    await screen.findByTestId("account-devices-code");
    expect(screen.queryByTestId("account-code")).toBeNull();
  });

  it("says to sign in first", async () => {
    accountDevicesMock.mockResolvedValue(view({ account: null, onList: false, devices: [] }));
    renderCard();
    expect(await screen.findByTestId("account-devices-signed-out")).toBeInTheDocument();
  });
});
