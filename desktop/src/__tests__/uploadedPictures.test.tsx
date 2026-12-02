// A peko's own picture (runtime ADR-137): drawn through the engine, the
// cropper's output fits one IPC packet, and a picture can be reported.

import { describe, expect, it, vi, beforeEach } from "vitest";
import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";

const avatarGetMock = vi.fn(async (_hash: string, _source?: unknown): Promise<string | null> => null);
const reportMock = vi.fn(async (..._args: unknown[]) => undefined);
vi.mock("../lib/api", () => ({
  avatarGet: (hash: string, source?: unknown) => avatarGetMock(hash, source),
  hubReportPicture: (...args: unknown[]) => reportMock(...args),
  PICTURE_REPORT_REASONS: ["harassment", "illegal", "impersonation", "spam", "other"],
}));

import PekoAvatar from "../components/peko/PekoAvatar";
import ReportPicture from "../components/peko/ReportPicture";
import { encodeCanvas, MAX_IMAGE_BASE64 } from "../components/peko/AvatarCropper";
import { pictureHash } from "../lib/avatarPresets";
import { pekoIdentity } from "../lib/pekoIdentity";

const HASH = "mzxw6ytboimzxw6ytboimzxw6y";

function withQueries(ui: React.ReactElement) {
  const client = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  return render(<QueryClientProvider client={client}>{ui}</QueryClientProvider>);
}

beforeEach(() => {
  avatarGetMock.mockReset();
  reportMock.mockReset();
});

describe("pictureHash", () => {
  it("reads only the img:<26 base32> form", () => {
    expect(pictureHash(`img:${HASH}`)).toBe(HASH);
    expect(pictureHash(` img:${HASH} `)).toBe(HASH);
    expect(pictureHash("img:short")).toBeNull();
    expect(pictureHash(`img:${HASH.toUpperCase()}`)).toBeNull();
    expect(pictureHash("garden:aloe")).toBeNull();
    expect(pictureHash(null)).toBeNull();
  });
});

describe("an uploaded picture", () => {
  it("is drawn from the engine, found by the peko's name here", async () => {
    avatarGetMock.mockResolvedValue("data:image/png;base64,AAAA");
    withQueries(<PekoAvatar peko={pekoIdentity({ name: "nova", avatar: `img:${HASH}` })} />);
    const face = screen.getByTestId("peko-avatar");
    expect(face).toHaveAttribute("data-picture", HASH);
    await waitFor(() =>
      expect(face.querySelector("img")?.getAttribute("src")).toBe("data:image/png;base64,AAAA"),
    );
    expect(avatarGetMock).toHaveBeenCalledWith(HASH, { name: "nova" });
    expect(face).not.toHaveTextContent("img:");
  });

  it("shows initials when the engine can't have it", async () => {
    avatarGetMock.mockResolvedValue(null);
    withQueries(
      <PekoAvatar
        peko={pekoIdentity({
          name: "nova bot",
          avatar: `img:${HASH}`,
          source: { hubId: "hub-1", public: true },
        })}
      />,
    );
    await waitFor(() => expect(avatarGetMock).toHaveBeenCalledWith(HASH, { hubId: "hub-1", public: true }));
    const face = screen.getByTestId("peko-avatar");
    expect(face).toHaveTextContent("NB");
    expect(face.querySelector("img")).toBeNull();
  });

  it("shows a picture not saved yet in place of the avatar", () => {
    withQueries(
      <PekoAvatar peko={pekoIdentity({ name: "nova", avatar: "garden:aloe" })} picture="data:image/png;base64,BBBB" />,
    );
    expect(screen.getByTestId("peko-avatar").querySelector("img")?.getAttribute("src")).toBe(
      "data:image/png;base64,BBBB",
    );
  });
});

describe("encodeCanvas", () => {
  const canvasWith = (png: string) =>
    ({ width: 256, height: 256, toDataURL: () => png }) as unknown as HTMLCanvasElement;

  it("keeps a PNG that fits one packet", () => {
    const png = `data:image/png;base64,${"A".repeat(1000)}`;
    expect(encodeCanvas(canvasWith(png))).toEqual({ image: "A".repeat(1000), dataUrl: png });
  });

  it("gives up rather than send more than one packet carries", () => {
    // jsdom has no 2D context, so there is no JPEG to fall back to.
    const png = `data:image/png;base64,${"A".repeat(MAX_IMAGE_BASE64 + 1)}`;
    expect(encodeCanvas(canvasWith(png))).toBeNull();
  });
});

describe("ReportPicture", () => {
  it("sends the report with its reason, then says so", async () => {
    reportMock.mockResolvedValue(undefined);
    render(<ReportPicture hub="https://hub.example" hash={HASH} />);
    fireEvent.click(screen.getByTestId("report-picture"));
    fireEvent.change(screen.getByRole("combobox"), { target: { value: "impersonation" } });
    fireEvent.click(screen.getByRole("button", { name: "Send report" }));
    await screen.findByTestId("report-picture-sent");
    expect(reportMock).toHaveBeenCalledWith("https://hub.example", HASH, "impersonation");
  });

  it("shows why a report failed", async () => {
    reportMock.mockRejectedValue(new Error("Sign in to report"));
    render(<ReportPicture hub="https://hub.example" hash={HASH} />);
    fireEvent.click(screen.getByTestId("report-picture"));
    fireEvent.click(screen.getByRole("button", { name: "Send report" }));
    expect(await screen.findByText("Sign in to report")).toBeInTheDocument();
  });
});
