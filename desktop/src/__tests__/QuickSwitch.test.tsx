import { fireEvent, render, screen } from "@testing-library/react";
import { expect, it, vi, onTestFinished } from "vitest";
import QuickSwitch from "../components/QuickSwitch";

const openGroup = vi.fn();
vi.mock("@tanstack/react-router", () => ({ useNavigate: () => vi.fn() }));
vi.mock("../components/PrincipalSidebar", () => ({
  useChatDirectory: () => ({ filtered: [], filteredRemote: [] }),
}));
vi.mock("../components/rail/GroupRail", () => ({
  useGroupDirectory: () => ({
    visible: [{ name: "Launch crew", channelId: "chan_launch", memberPrincipals: ["aria"] }],
    open: openGroup,
  }),
}));
vi.mock("../components/PeopleSection", () => ({
  usePeople: () => [],
  usePersonDmNavigate: () => vi.fn(),
}));
vi.mock("../pages/Settings", () => ({ useSettingsGroups: () => [] }));
vi.mock("../components/TitleBar", () => ({ IS_MAC: true }));

it("opens the switcher with Cmd+K, filters groups and preserves the group sender", () => {
  // jsdom has no native modal dialog lifecycle.
  const prototype = HTMLDialogElement.prototype;
  const original = Object.getOwnPropertyDescriptors(prototype);
  onTestFinished(() => {
    for (const key of ["showModal", "close"] as const) {
      if (original[key]) Object.defineProperty(prototype, key, original[key]);
      else Reflect.deleteProperty(prototype, key);
    }
  });
  Object.defineProperties(prototype, {
    showModal: {
      configurable: true,
      value(this: HTMLDialogElement) {
        this.open = true;
      },
    },
    close: {
      configurable: true,
      value(this: HTMLDialogElement) {
        this.open = false;
      },
    },
  });
  render(<QuickSwitch onCreate={vi.fn()} onGroup={vi.fn()} />);
  fireEvent.keyDown(document, { key: "k", metaKey: true });
  const input = screen.getByRole("combobox");
  fireEvent.change(input, { target: { value: "LAUNCH" } });
  expect(screen.getByRole("option", { selected: true })).toHaveTextContent("Launch crew");
  fireEvent.keyDown(input, { key: "Enter" });
  expect(openGroup).toHaveBeenCalledWith("chan_launch", "local", ["aria"]);
  expect(screen.queryByRole("dialog")).toBeNull();
});
