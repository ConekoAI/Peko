// Only the native validator can turn an offer into a usable theme.
export interface ThemeMod {
  kind: "theme";
  name: string;
  id: string;
  version: number;
  light: string;
  dark: string;
  tint: number;
}

export interface ModOffer {
  manifest: string;
  theme: ThemeMod;
}

export function isOffer(value: unknown): value is ModOffer {
  const row = value as Partial<ModOffer> | null;
  return (
    typeof row?.manifest === "string" &&
    row.manifest.length <= 1024 &&
    typeof row.theme?.name === "string" &&
    typeof row.theme.id === "string" &&
    typeof row.theme.version === "number" &&
    /^#[a-f0-9]{6}$/i.test(row.theme.light) &&
    /^#[a-f0-9]{6}$/i.test(row.theme.dark)
  );
}

export function offerMod(manifest: string) {
  window.dispatchEvent(
    new CustomEvent("peko-mod-preview", { detail: manifest }),
  );
}

// The app owns every rule and property. No stylesheets from a mod.
export function applyMod(theme?: ThemeMod) {
  const root = document.documentElement;
  if (!theme) {
    delete root.dataset.mod;
    for (const key of ["light", "dark", "tint"])
      root.style.removeProperty("--mod-" + key);
    return;
  }
  root.style.setProperty("--mod-light", theme.light);
  root.style.setProperty("--mod-dark", theme.dark);
  root.style.setProperty("--mod-tint", theme.tint + "%");
  root.dataset.mod = theme.id;
}
