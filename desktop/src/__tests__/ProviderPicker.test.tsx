// The endpoint form starts from the providers the engine names: one is
// searched for and chosen, or "Custom endpoint" shows every field.

import { describe, it, expect, vi, beforeEach } from "vitest";
import { render, screen, fireEvent, waitFor } from "@testing-library/react";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { useState } from "react";

import type { ProviderInfo } from "../types";

const provider = (over: Partial<ProviderInfo> & { id: string; name: string; baseUrl: string }): ProviderInfo => ({
  apiFormat: "openai_completions",
  auth: ["key"],
  hasBalance: false,
  source: "bundled",
  ...over,
});
const BUNDLED: ProviderInfo[] = [
  provider({
    id: "openai",
    name: "OpenAI",
    baseUrl: "https://api.openai.com/v1",
    apiFormat: "openai_responses",
    keyUrl: "https://platform.openai.com/api-keys",
  }),
  provider({
    id: "openai-chatgpt-plan",
    name: "OpenAI (ChatGPT plan)",
    baseUrl: "https://api.openai.com/v1",
    apiFormat: "openai_responses",
    auth: ["plan"],
  }),
  provider({
    id: "anthropic",
    name: "Anthropic",
    baseUrl: "https://api.anthropic.com",
    apiFormat: "anthropic_messages",
    keyUrl: "https://console.anthropic.com/settings/keys",
  }),
  provider({ id: "deepseek", name: "DeepSeek", baseUrl: "https://api.deepseek.com" }),
  provider({ id: "ollama", name: "Ollama (this computer)", baseUrl: "http://localhost:11434/v1", auth: ["none"] }),
];
const MORE = provider({
  id: "acme",
  name: "Acme AI",
  baseUrl: "https://api.acme.example/v1",
  source: "models_dev",
});

const providerListMock = vi.fn(async (search?: string): Promise<ProviderInfo[]> =>
  search ? [...BUNDLED, MORE].filter((p) => p.name.toLowerCase().includes(search.toLowerCase())) : BUNDLED,
);
const openUrlMock = vi.fn(async (_url: string) => {});
vi.mock("../lib/api", () => ({
  providerList: (search?: string) => providerListMock(search),
  modelDiscover: async () => [],
}));
vi.mock("@tauri-apps/plugin-opener", () => ({ openUrl: (url: string) => openUrlMock(url) }));

import EndpointForm, {
  EMPTY_ENDPOINT,
  endpointArgs,
  isEndpointValid,
  type EndpointDraft,
} from "../components/models/EndpointForm";

let latest: EndpointDraft = EMPTY_ENDPOINT;
const usePlan = vi.fn();
function Harness() {
  const [draft, setDraft] = useState<EndpointDraft>(EMPTY_ENDPOINT);
  latest = draft;
  return <EndpointForm value={draft} onChange={setDraft} onUsePlan={usePlan} />;
}

function renderForm() {
  const qc = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  return render(
    <QueryClientProvider client={qc}>
      <Harness />
    </QueryClientProvider>,
  );
}

beforeEach(() => {
  providerListMock.mockClear();
  openUrlMock.mockClear();
  usePlan.mockClear();
  latest = EMPTY_ENDPOINT;
});

describe("choosing a provider", () => {
  it("lists the providers, with a search bar and a custom endpoint", async () => {
    renderForm();
    await screen.findByTestId("provider-picker");
    expect(screen.getByTestId("provider-search")).toBeTruthy();
    expect(screen.getByTestId("provider-custom")).toBeTruthy();
    for (const p of BUNDLED) expect(screen.getByTestId(`provider-${p.id}`)).toBeTruthy();
    // Until something is chosen there is no address to fill in.
    expect(screen.queryByLabelText(/base url/i)).toBeNull();
  });

  it("filters as you type and adds what models.dev knows", async () => {
    renderForm();
    const search = await screen.findByTestId("provider-search");
    fireEvent.change(search, { target: { value: "deep" } });
    expect(screen.getByTestId("provider-deepseek")).toBeTruthy();
    expect(screen.queryByTestId("provider-openai")).toBeNull();

    fireEvent.change(search, { target: { value: "acme" } });
    await screen.findByTestId("provider-acme");
    expect(screen.getByTestId("provider-more")).toBeTruthy();
    expect(providerListMock).toHaveBeenCalledWith("acme");
    fireEvent.click(screen.getByTestId("provider-acme"));
    expect(latest.baseUrl).toBe("https://api.acme.example/v1");
  });

  it("lists a plan as a row of its own, found by its name, that opens the sign-in", async () => {
    renderForm();
    const search = await screen.findByTestId("provider-search");
    fireEvent.change(search, { target: { value: "chatgpt" } });
    expect(screen.queryByTestId("provider-openai")).toBeNull();
    fireEvent.click(screen.getByTestId("provider-openai-chatgpt-plan"));
    expect(usePlan).toHaveBeenCalled();
    // Nothing is filled in: a plan has no key and adds its own models.
    expect(latest).toEqual(EMPTY_ENDPOINT);
    expect(screen.getByTestId("provider-picker")).toBeTruthy();
  });

  it("leaves plans out where no sign-in can be opened", async () => {
    const qc = new QueryClient({ defaultOptions: { queries: { retry: false } } });
    function Bare() {
      const [draft, setDraft] = useState<EndpointDraft>(EMPTY_ENDPOINT);
      return <EndpointForm value={draft} onChange={setDraft} />;
    }
    render(
      <QueryClientProvider client={qc}>
        <Bare />
      </QueryClientProvider>,
    );
    await screen.findByTestId("provider-openai");
    expect(screen.queryByTestId("provider-openai-chatgpt-plan")).toBeNull();
  });

  it("says when nothing matches and still offers a custom endpoint", async () => {
    renderForm();
    const search = await screen.findByTestId("provider-search");
    fireEvent.change(search, { target: { value: "zzzz" } });
    await screen.findByTestId("provider-none");
    expect(screen.getByTestId("provider-custom")).toBeTruthy();
  });

  it("fills in the address and format, leaving the key and the model", async () => {
    renderForm();
    fireEvent.click(await screen.findByTestId("provider-anthropic"));
    expect(latest.baseUrl).toBe("https://api.anthropic.com");
    expect(latest.apiFormat).toBe("anthropic");
    expect(latest.needsKey).toBe(true);
    expect(screen.getByTestId("provider-chosen").textContent).toContain("Anthropic");
    expect(screen.queryByLabelText(/base url/i)).toBeNull();
    expect(screen.getByLabelText(/api key/i)).toBeTruthy();
    expect(screen.getByLabelText(/model id/i)).toBeTruthy();

    fireEvent.click(screen.getByTestId("provider-key-link"));
    expect(openUrlMock).toHaveBeenCalledWith("https://console.anthropic.com/settings/keys");

    // What is added is the endpoint itself; nothing names the provider.
    fireEvent.change(screen.getByLabelText(/api key/i), { target: { value: "sk-ant" } });
    fireEvent.change(screen.getByLabelText(/model id/i), { target: { value: "claude-sonnet-5-5" } });
    expect(isEndpointValid(latest)).toBe(true);
    expect(endpointArgs(latest)).toEqual({
      custom: true,
      apiFormat: "anthropic",
      baseUrl: "https://api.anthropic.com",
      model: ["claude-sonnet-5-5"],
      requiresKey: true,
      key: "sk-ant",
    });
  });

  it("asks no key of a server on this computer", async () => {
    renderForm();
    fireEvent.click(await screen.findByTestId("provider-ollama"));
    expect(latest.needsKey).toBe(false);
    expect(screen.queryByLabelText(/api key/i)).toBeNull();
  });

  it("takes OpenAI's own row as a key", async () => {
    renderForm();
    fireEvent.click(await screen.findByTestId("provider-openai"));
    expect(latest.apiFormat).toBe("responses");
    expect(latest.needsKey).toBe(true);
    expect(usePlan).not.toHaveBeenCalled();
    expect(screen.getByLabelText(/api key/i)).toBeTruthy();
  });

  it("lets a chosen provider's address be edited, or another be chosen", async () => {
    renderForm();
    fireEvent.click(await screen.findByTestId("provider-deepseek"));
    fireEvent.click(screen.getByTestId("provider-edit-address"));
    const url = screen.getByLabelText(/base url/i) as HTMLInputElement;
    expect(url.value).toBe("https://api.deepseek.com");
    fireEvent.change(url, { target: { value: "https://proxy.example/v1" } });
    expect(latest.baseUrl).toBe("https://proxy.example/v1");

    fireEvent.click(screen.getByTestId("provider-back"));
    await screen.findByTestId("provider-picker");
    expect(latest.baseUrl).toBe("");
  });
});

describe("a custom endpoint", () => {
  it("shows every field and takes any address", async () => {
    renderForm();
    fireEvent.click(await screen.findByTestId("provider-custom"));
    fireEvent.change(screen.getByLabelText(/base url/i), { target: { value: "http://10.0.0.5:8000/v1" } });
    fireEvent.change(screen.getByLabelText(/api key/i), { target: { value: "k" } });
    fireEvent.change(screen.getByLabelText(/model id/i), { target: { value: "my-model" } });
    expect(isEndpointValid(latest)).toBe(true);
    expect(endpointArgs(latest).baseUrl).toBe("http://10.0.0.5:8000/v1");
    expect(screen.getByLabelText(/api format/i)).toBeTruthy();
  });

  it("is the whole form when the engine has no provider list", async () => {
    providerListMock.mockImplementationOnce(async () => []);
    renderForm();
    await waitFor(() => expect(providerListMock).toHaveBeenCalled());
    expect(screen.queryByTestId("provider-picker")).toBeNull();
    expect(screen.queryByTestId("provider-back")).toBeNull();
    expect(screen.getByLabelText(/base url/i)).toBeTruthy();
  });
});
