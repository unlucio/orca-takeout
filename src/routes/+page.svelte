<script lang="ts">
  import { onMount, tick } from "svelte";
  import { invoke } from "@tauri-apps/api/core";
  import { save, open as openDialog } from "@tauri-apps/plugin-dialog";
  import { homeDir } from "@tauri-apps/api/path";

  type ExportMode = "filament" | "process" | "printer";
  type ExportStyle = "flattened" | "native";

  const LS_KEY = "orca_takeout_profile_root";

  let orcaDir = "";
  let exportMode: ExportMode = "filament";
  let exportStyle: ExportStyle = "flattened";
  let makePortable = true;

  let profiles: string[] = [];
  let selectedProfiles: string[] = [];
  let status = "Ready.";
  let initialized = false;

  function listCommand(mode: ExportMode) {
    if (mode === "filament") return "list_user_filament_profiles";
    if (mode === "process") return "list_user_process_profiles";
    return "list_user_machine_profiles";
  }

  function exportCommand(mode: ExportMode) {
    if (mode === "filament") return "export_filament_profile";
    if (mode === "process") return "export_process_profile";
    return "export_machine_profile";
  }

  function exportDefaultFilename(mode: ExportMode, name: string) {
    const kind = mode === "filament" ? "filament" : mode === "process" ? "process" : "printer";
    const style = exportStyle === "native" ? "native" : "flat";
    return `${name} ${kind} ${style}.json`;
  }

  function normalizeProfileRootPath(input: string): string {
    if (!input) return input;
    let p = input.replaceAll("/", "\\");
    while (p.endsWith("\\") && p.length > 3) p = p.slice(0, -1);

    const lower = p.toLowerCase();
    if (lower.endsWith("\\filament") || lower.endsWith("\\process") || lower.endsWith("\\machine")) {
      p = p.slice(0, p.lastIndexOf("\\"));
    }
    if (p.toLowerCase().endsWith("\\user")) return `${p}\\default`;
    if (p.toLowerCase().endsWith("\\orcaslicer")) return `${p}\\user\\default`;
    return p;
  }

  async function computeDefaultOrcaProfileRoot() {
    const h = await homeDir();
    return `${h}AppData\\Roaming\\OrcaSlicer\\user\\default`;
  }

  async function initOrcaDir() {
    const saved = localStorage.getItem(LS_KEY);
    if (saved && saved.trim().length > 0) {
      orcaDir = normalizeProfileRootPath(saved);
      localStorage.setItem(LS_KEY, orcaDir);
      return;
    }
    orcaDir = normalizeProfileRootPath(await computeDefaultOrcaProfileRoot());
    localStorage.setItem(LS_KEY, orcaDir);
  }

  async function loadProfiles() {
    if (!orcaDir || !initialized) return;

    status = "Loading profiles…";
    profiles = [];
    selectedProfiles = [];

    try {
      const cmd = listCommand(exportMode);
      profiles = await invoke<string[]>(cmd, { orcaDir });

      if (profiles.length) {
        selectedProfiles = [profiles[0]];
        status = `Loaded ${profiles.length} ${exportMode} profile(s).`;
      } else {
        status = `No ${exportMode} profiles found.`;
      }
    } catch (e) {
      status = `Error loading profiles: ${String(e)}`;
    }
  }

  onMount(async () => {
    await initOrcaDir();
    initialized = true;
    await tick();
    await loadProfiles();
  });

  async function setMode(mode: ExportMode) {
    if (exportMode === mode) return;
    exportMode = mode;
    await loadProfiles();
  }

  function setStyle(style: ExportStyle) {
    exportStyle = style;
  }

  async function selectOrcaDir() {
    const picked = await openDialog({
      directory: true,
      multiple: false,
      title: "Select Orca folder (OrcaSlicer / user / default / filament …)",
    });

    if (typeof picked === "string") {
      orcaDir = normalizeProfileRootPath(picked);
      localStorage.setItem(LS_KEY, orcaDir);
      await tick();
      await loadProfiles();
    }
  }

  async function exportSelected() {
    if (!orcaDir || selectedProfiles.length === 0) return;

    const cmd = exportCommand(exportMode);
    const portable = exportStyle === "native" ? false : (exportMode === "printer" ? false : makePortable);

    // Single export -> Save file
    if (selectedProfiles.length === 1) {
      const name = selectedProfiles[0];
      const path = await save({
        defaultPath: exportDefaultFilename(exportMode, name),
        title: "Export profile",
      });
      if (!path) return;

      try {
        status = "Exporting…";
        await invoke(cmd, {
          start: name,
          outputPath: path,
          orcaDir,
          portable,
          style: exportStyle,
        });
        status = "Export finished.";
      } catch (e) {
        status = `Export error: ${String(e)}`;
      }
      return;
    }

    // Multi export -> Folder
    const targetDir = await openDialog({
      directory: true,
      multiple: false,
      title: "Select export folder",
    });
    if (typeof targetDir !== "string" || !targetDir) return;

    let ok = 0;
    let fail = 0;

    for (const name of selectedProfiles) {
      const filename = exportDefaultFilename(exportMode, name);

      try {
        status = `Exporting ${ok + fail + 1}/${selectedProfiles.length}…`;
        await invoke("export_to_folder", {
          mode: exportMode,
          start: name,
          targetDir,
          filename,
          orcaDir,
          portable,
          style: exportStyle,
        });
        ok += 1;
      } catch {
        fail += 1;
      }
    }

    status =
      fail === 0
        ? `Exported ${ok} profile(s) to folder.`
        : `Exported ${ok} profile(s), ${fail} failed.`;
  }

  async function exportZip() {
    if (selectedProfiles.length === 0) {
      status = "Select at least one profile for ZIP export.";
      return;
    }

    const path = await save({
      defaultPath: `orca-${exportMode}-${exportStyle}.zip`,
      title: "Export profiles as ZIP",
    });
    if (!path) return;

    const portable = exportStyle === "native" ? false : (exportMode === "printer" ? false : makePortable);

    try {
      status = "Creating ZIP…";
      await invoke("export_zip", {
        mode: exportMode,
        starts: selectedProfiles,
        outputPath: path,
        orcaDir,
        portable,
        style: exportStyle,
      });
      status = "ZIP export finished.";
    } catch (e) {
      status = `ZIP export failed: ${String(e)}`;
    }
  }
</script>

<div class="card">
  <strong>Orca profile root</strong>
  <div class="row">
    <input class="path" type="text" bind:value={orcaDir} readonly />
    <button on:click={selectOrcaDir} type="button">Browse…</button>
  </div>
</div>

<div class="card">
  <strong>Export type</strong>
  <div class="row">
    <button on:click={() => setMode("filament")} class:active={exportMode === "filament"} type="button">Filament</button>
    <button on:click={() => setMode("process")} class:active={exportMode === "process"} type="button">Process</button>
    <button on:click={() => setMode("printer")} class:active={exportMode === "printer"} type="button">Printer</button>
  </div>

  <div class="row" style="margin-top:0.75rem;">
    <strong style="min-width:110px;">Export style</strong>
    <button on:click={() => setStyle("flattened")} class:active={exportStyle === "flattened"} type="button">
      Flattened
    </button>
    <button on:click={() => setStyle("native")} class:active={exportStyle === "native"} type="button">
      Native
    </button>
  </div>

  <label class="check">
    <input
      type="checkbox"
      bind:checked={makePortable}
      disabled={exportMode === "printer" || exportStyle === "native"}
    />
    Make portable (remove printer ties)
  </label>

  <div class="hint">
    {#if exportStyle === "native"}
      Native exports the original Orca preset JSON (+ .info) without changes (best for importing back into Orca).
    {:else}
      Flattened merges inheritance into a standalone preset. Portable only affects the exported JSON.
    {/if}
  </div>
</div>

<div class="row">
  <select bind:value={selectedProfiles} class="select" multiple size="12">
    {#if profiles.length === 0}
      <option disabled selected>— no {exportMode} profiles found —</option>
    {:else}
      {#each profiles as p}
        <option value={p}>{p}</option>
      {/each}
    {/if}
  </select>

  <div class="col">
    <button on:click={loadProfiles} type="button">↻ Refresh</button>

    <button on:click={exportSelected} disabled={selectedProfiles.length === 0 || !orcaDir} type="button" class="primary">
      Export selected ({selectedProfiles.length})
    </button>

    <button on:click={exportZip} disabled={selectedProfiles.length === 0 || !orcaDir} type="button">
      Export as ZIP
    </button>

    <div class="hint">Tip: Hold <b>Ctrl</b> to select multiple items.</div>
  </div>
</div>

<div class="status">{status}</div>

<style>
  .card { margin-bottom: 1rem; padding: 0.75rem; border: 1px solid #ccc; border-radius: 10px; }
  .row { display: flex; gap: 0.5rem; align-items: flex-start; margin-top: 0.5rem; }
  .col { display: flex; flex-direction: column; gap: 0.5rem; min-width: 220px; }
  .path { flex: 1; padding: 0.45rem; min-width: 320px; }
  .select { flex: 1; padding: 0.4rem; min-width: 420px; }
  .check { display: flex; gap: 0.5rem; align-items: center; margin-top: 0.6rem; }
  button.active { font-weight: 700; }
  .primary { padding: 0.55rem 0.75rem; }
  .hint { opacity: 0.75; font-size: 0.95em; margin-top: 0.35rem; }
  .status { margin-top: 0.75rem; opacity: 0.85; font-size: 0.95em; }
</style>
