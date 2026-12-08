import { Viewport } from './viewport.js';
import { openRecovery } from './recovery.js';

const byId = id => document.getElementById(id);
const canvas = byId('viewport');
const status = byId('status');
const stageMessage = byId('viewport-message');
const ring = byId('brush-ring');
const size = byId('size');
const strength = byId('strength');
const mirror = byId('mirror');
const hardEdgeAngle = byId('hard-edge-angle');
const hardEdgeKey = 'oxybrush-hard-edge-angle';
const brushes = [...byId('brushes').querySelectorAll('button')];
const fileInput = byId('file-input');
const pieces = byId('pieces');

let sculpt;
let BrowserSculpt;
let viewport;
let projectName = 'Untitled';
let brush = 'Draw';
let dirty = false;
let drag = null;
let frame = 0;
let loading = false;
const vertexUpdates = new Set();
const fileLimit = 32 * 1024 * 1024;

let recovery;
let draft;
let revision = 0;
let savedRevision = -1;
let savingRevision = -1;
let discardedRevision = -1;
let recoveryTimer = 0;

function showDraft(snapshot) {
    draft = snapshot;
    byId('recovery-controls').hidden = !snapshot;
    byId('recovery-name').textContent = snapshot?.name || '';
}

function scheduleRecovery() {
    clearTimeout(recoveryTimer);
    if (recovery && dirty && savedRevision !== revision && savingRevision !== revision && discardedRevision !== revision) {
        recoveryTimer = setTimeout(saveRecovery, 700);
    }
}

async function saveRecovery() {
    clearTimeout(recoveryTimer);
    if (!recovery || !dirty || loading || drag || savedRevision === revision || savingRevision === revision || discardedRevision === revision) return;
    const captured = revision;
    savingRevision = captured;
    try {
        const bytes = sculpt.save_project();
        if (bytes.length > fileLimit) throw new Error('The project exceeds the recovery size limit.');
        const snapshot = {
            id: crypto.randomUUID(),
            name: projectName,
            bytes,
            time: Date.now(),
        };
        const stored = await recovery.save(snapshot);
        showDraft(stored);
        if (captured === revision && stored.id === snapshot.id) {
            savedRevision = captured;
            announce('Recovery saved in this browser.');
        }
    } catch (error) {
        if (revision === captured) announce(`Could not save recovery. ${error.message || error}`, true);
    } finally {
        if (savingRevision === captured) savingRevision = -1;
    }
}

function projectEdited(message) {
    revision++;
    dirty = true;
    announce(message);
    scheduleRecovery();
}

function announce(message, error = false) {
    status.textContent = message;
    status.toggleAttribute('data-error', error);
}

function showHardEdgeAngle() {
    const angle = hardEdgeAngle.valueAsNumber;
    byId('hard-edge-value').textContent = angle === 180 ? '180° (Off)' : `${angle}°`;
}

function requestDraw() {
    if (frame) return;
    frame = requestAnimationFrame(() => {
        frame = 0;
        for (const index of vertexUpdates) viewport.update(sculpt, index);
        vertexUpdates.clear();
        viewport.draw(sculpt);
    });
}

function changed(index) {
    vertexUpdates.add(index);
    requestDraw();
}

function refreshButtons() {
    byId('undo').disabled = !sculpt.can_undo();
    byId('redo').disabled = !sculpt.can_redo();
    byId('save-project').disabled = loading;
    byId('export-obj').disabled = loading || sculpt.triangles() === 0;
    byId('clear-mask').disabled = loading || !sculpt.has_mask();
    byId('recover').disabled = loading;
    byId('discard-recovery').disabled = loading;
    byId('open-project').disabled = loading;
    byId('new-project').disabled = loading;
    for (const control of [...brushes, size, strength, mirror]) control.disabled = !sculpt.sculptable();
}

function selectPiece(index) {
    if (drag) stopDrag(drag.id, false);
    sculpt.select(index);
    for (const [i, item] of [...pieces.children].entries()) {
        item.firstElementChild.setAttribute('aria-current', String(i === sculpt.selected()));
    }
    refreshButtons();
    requestDraw();
    if (!sculpt.sculptable()) {
        announce('This piece is view-only in the preview. Open it in desktop Beta for full editing.');
    } else {
        announce(sculpt.piece_name(index));
    }
}

function installProject(name) {
    clearTimeout(recoveryTimer);
    revision++;
    savedRevision = -1;
    projectName = name;
    dirty = false;
    byId('project-name').textContent = projectName;
    byId('scene-stats').textContent = `${sculpt.triangles().toLocaleString()} visible triangles`;
    pieces.replaceChildren();
    for (let index = 0; index < sculpt.piece_count(); index++) {
        const item = document.createElement('li');
        const button = document.createElement('button');
        button.type = 'button';
        button.textContent = sculpt.piece_name(index);
        button.setAttribute('aria-current', String(index === sculpt.selected()));
        if (!sculpt.visible(index)) {
            const hidden = document.createElement('span');
            hidden.textContent = 'Hidden';
            button.append(hidden);
        }
        button.addEventListener('click', () => selectPiece(index));
        item.append(button);
        pieces.append(item);
    }
    stageMessage.hidden = sculpt.triangles() > 0;
    stageMessage.textContent = 'This project has no visible meshes.';
    vertexUpdates.clear();
    viewport.replace(sculpt);
    refreshButtons();
    requestDraw();
}

function brushAt(event) {
    if (event.shiftKey) return 'Smooth';
    return brush;
}

function point(event) {
    const box = canvas.getBoundingClientRect();
    const x = (event.clientX - box.left) / box.width;
    const y = (event.clientY - box.top) / box.height;
    return [2 * x - 1, 1 - 2 * y, box.width / box.height, event.pointerType === 'pen' ? event.pressure : 1];
}

function updateRing(event) {
    const box = canvas.getBoundingClientRect();
    ring.hidden = loading || !sculpt.sculptable() || Boolean(drag && drag.mode !== 'sculpt');
    ring.style.left = `${event.clientX - box.left}px`;
    ring.style.top = `${event.clientY - box.top}px`;
    ring.style.setProperty('--diameter', `${size.valueAsNumber * 2}px`);
}

function startDrag(event) {
    if (drag || loading || ![0, 1, 2].includes(event.button)) return;
    event.preventDefault();
    let mode = event.button === 1 ? 'pan' : 'orbit';
    if (event.button === 0 && sculpt.sculptable()) {
        const radius = size.valueAsNumber / canvas.clientHeight;
        sculpt.configure_brush(brushAt(event), radius, strength.valueAsNumber / 100, mirror.checked);
        if (sculpt.start_stroke(...point(event), event.altKey)) {
            mode = 'sculpt';
            changed(sculpt.selected());
        }
    }
    drag = { id: event.pointerId, mode, x: event.clientX, y: event.clientY };
    canvas.setPointerCapture(event.pointerId);
    updateRing(event);
}

function moveDrag(event) {
    updateRing(event);
    if (!drag || drag.id !== event.pointerId) return;
    const dx = event.clientX - drag.x;
    const dy = event.clientY - drag.y;
    drag.x = event.clientX;
    drag.y = event.clientY;
    if (drag.mode === 'sculpt') {
        if (sculpt.move_stroke(...point(event))) changed(sculpt.selected());
    } else {
        if (drag.mode === 'pan' || event.shiftKey) sculpt.pan(dx / canvas.clientHeight, dy / canvas.clientHeight);
        else sculpt.orbit(dx * 0.008, dy * 0.008);
        requestDraw();
    }
}

function stopDrag(pointerId, cancel) {
    if (!drag || drag.id !== pointerId) return;
    if (drag.mode === 'sculpt') {
        if (cancel) {
            sculpt.cancel_stroke();
        } else if (sculpt.end_stroke()) {
            projectEdited(`${projectName} · Unsaved changes`);
        }
        changed(sculpt.selected());
    }
    drag = null;
    scheduleRecovery();
    refreshButtons();
}

function historyMove(redo) {
    stopDrag(drag?.id, false);
    if (redo ? sculpt.redo() : sculpt.undo()) {
        for (const index of viewport.geometry.keys()) changed(index);
        projectEdited(redo ? 'Redid edit.' : 'Undid edit.');
    }
    refreshButtons();
}

function confirmReplacement() {
    return !dirty || confirm('Replace the current project? Download a copy first to keep your unsaved edits.');
}

async function openFile(file) {
    if (!file || loading) return;
    const extension = file.name.split('.').at(-1).toLowerCase();
    if (!['oxb', 'obj'].includes(extension)) {
        announce('Choose an .oxb project or .obj mesh.', true);
        return;
    }
    if (file.size > fileLimit) {
        announce('Choose a file up to 32 MiB.', true);
        return;
    }
    stopDrag(drag?.id, false);
    if (!confirmReplacement()) return;
    loading = true;
    refreshButtons();
    announce(`Opening ${file.name}…`);
    try {
        const name = file.name.slice(0, -(extension.length + 1));
        const bytes = new Uint8Array(await file.arrayBuffer());
        if (extension === 'obj') sculpt.import_obj(name, bytes);
        else sculpt.open_project(bytes);
        installProject(name);
        if (extension === 'obj') projectEdited(`Imported ${file.name}.`);
        else if (sculpt.sculptable()) announce(`Opened ${file.name}.`);
        else announce('Opened project. The selected piece is view-only in this preview.');
    } catch (error) {
        announce(`Could not open file. ${String(error)}`, true);
    } finally {
        loading = false;
        scheduleRecovery();
        refreshButtons();
    }
}

async function recoverDraft() {
    if (!recovery || !draft || loading) return;
    stopDrag(drag?.id, false);
    if (!confirmReplacement()) return;
    loading = true;
    refreshButtons();
    try {
        const snapshot = await recovery.read();
        showDraft(snapshot);
        if (snapshot) {
            sculpt.open_project(snapshot.bytes);
            installProject(snapshot.name);
            dirty = true;
            savedRevision = revision;
            announce(`Recovered ${snapshot.name} from this browser.`);
        } else {
            announce('The recovery draft is no longer available.', true);
        }
    } catch (error) {
        announce(`Could not recover the draft. ${String(error)}`, true);
    } finally {
        loading = false;
        scheduleRecovery();
        refreshButtons();
    }
}

async function discardDraft() {
    if (!recovery || !draft || !confirm(`Discard the recovery copy of “${draft.name}”?`)) return;
    try {
        showDraft(await recovery.discard(draft.id));
        if (!draft) {
            clearTimeout(recoveryTimer);
            discardedRevision = revision;
            savedRevision = -1;
            announce('Discarded the recovery copy.');
        }
    } catch (error) {
        announce(`Could not discard the draft. ${String(error)}`, true);
    }
}

function download(extension) {
    stopDrag(drag?.id, false);
    try {
        const project = extension === 'oxb';
        const bytes = project ? sculpt.save_project() : sculpt.export_obj();
        const url = URL.createObjectURL(new Blob([bytes], { type: 'application/octet-stream' }));
        const link = document.createElement('a');
        link.href = url;
        link.download = `${projectName}.${extension}`;
        document.body.append(link);
        link.click();
        link.remove();
        setTimeout(() => URL.revokeObjectURL(url), 5_000);
        if (project) dirty = false;
        announce(`Downloaded ${link.download}.`);
    } catch (error) {
        announce(`Could not save file. ${String(error)}`, true);
    }
}

function wireControls() {
    canvas.addEventListener('pointerdown', startDrag);
    canvas.addEventListener('pointermove', moveDrag);
    canvas.addEventListener('pointerup', event => stopDrag(event.pointerId, false));
    canvas.addEventListener('pointercancel', event => stopDrag(event.pointerId, true));
    canvas.addEventListener('lostpointercapture', event => stopDrag(event.pointerId, true));
    canvas.addEventListener('pointerleave', () => { ring.hidden = true; });
    canvas.addEventListener('contextmenu', event => event.preventDefault());
    canvas.addEventListener('wheel', event => {
        event.preventDefault();
        if (drag) return;
        const units = event.deltaMode === 1 ? 16 : event.deltaMode === 2 ? canvas.clientHeight : 1;
        sculpt.zoom(Math.max(-0.5, Math.min(0.5, event.deltaY * units * 0.001)));
        requestDraw();
    }, { passive: false });
    canvas.addEventListener('webglcontextlost', event => {
        event.preventDefault();
        announce('The graphics context was interrupted. You can still download your project.', true);
    });
    canvas.addEventListener('webglcontextrestored', () => {
        viewport = new Viewport(canvas);
        viewport.replace(sculpt);
        requestDraw();
        announce('Viewport restored.');
    });
    byId('open-project').addEventListener('click', () => fileInput.click());
    fileInput.addEventListener('change', () => {
        const file = fileInput.files[0];
        fileInput.value = '';
        openFile(file);
    });
    byId('save-project').addEventListener('click', () => download('oxb'));
    byId('export-obj').addEventListener('click', () => download('obj'));
    byId('clear-mask').addEventListener('click', () => {
        stopDrag(drag?.id, false);
        if (sculpt.clear_mask()) {
            projectEdited('Cleared the mask.');
            changed(sculpt.selected());
        }
        refreshButtons();
    });
    byId('recover').addEventListener('click', recoverDraft);
    byId('discard-recovery').addEventListener('click', discardDraft);
    const stage = byId('stage');
    const dropMessage = byId('drop-message');
    const hideDrop = () => {
        stage.removeAttribute('data-drop');
        dropMessage.hidden = true;
    };
    window.addEventListener('dragover', event => {
        if (!event.dataTransfer?.types.includes('Files')) return;
        event.preventDefault();
        event.dataTransfer.dropEffect = loading ? 'none' : 'copy';
        stage.toggleAttribute('data-drop', !loading);
        dropMessage.hidden = loading;
    });
    window.addEventListener('dragleave', event => {
        if (!event.relatedTarget) hideDrop();
    });
    window.addEventListener('drop', event => {
        if (!event.dataTransfer?.types.includes('Files')) return;
        event.preventDefault();
        hideDrop();
        const files = event.dataTransfer.files;
        if (files.length === 1) openFile(files[0]);
        else if (files.length > 1) announce('Drop one project or mesh at a time.', true);
    });
    document.addEventListener('visibilitychange', () => {
        if (document.visibilityState === 'hidden') saveRecovery();
    });
    byId('new-project').addEventListener('click', () => {
        stopDrag(drag?.id, false);
        if (!confirmReplacement()) return;
        sculpt.free();
        sculpt = new BrowserSculpt();
        sculpt.set_hard_edge_angle(hardEdgeAngle.valueAsNumber);
        installProject('Untitled');
        announce('New project.');
    });
    byId('undo').addEventListener('click', () => historyMove(false));
    byId('redo').addEventListener('click', () => historyMove(true));
    byId('frame').addEventListener('click', () => {
        sculpt.frame_view();
        requestDraw();
    });
    hardEdgeAngle.addEventListener('input', showHardEdgeAngle);
    hardEdgeAngle.addEventListener('change', () => {
        const angle = hardEdgeAngle.valueAsNumber;
        if (sculpt.set_hard_edge_angle(angle)) {
            vertexUpdates.clear();
            viewport.replace(sculpt);
            requestDraw();
        }
        try {
            localStorage.setItem(hardEdgeKey, String(angle));
        } catch {
            // Shading is still available when browser storage is blocked.
        }
    });
    size.addEventListener('input', () => { byId('size-value').textContent = `${size.value} px`; });
    strength.addEventListener('input', () => { byId('strength-value').textContent = (strength.valueAsNumber / 100).toFixed(2); });
    for (const control of brushes) control.addEventListener('click', () => {
        brush = control.dataset.brush;
        for (const button of brushes) button.setAttribute('aria-pressed', String(button === control));
    });
    document.addEventListener('keydown', event => {
        if (loading) return;
        const key = event.key.toLowerCase();
        if ((event.ctrlKey || event.metaKey) && key === 'z') {
            event.preventDefault();
            historyMove(event.shiftKey);
        } else if (key === 'escape' && drag) {
            stopDrag(drag.id, true);
        } else if (key === 'f' && !event.ctrlKey && !event.metaKey) {
            sculpt.frame_view();
            requestDraw();
        }
    });
    window.addEventListener('beforeunload', event => {
        if (dirty && revision !== savedRevision) event.preventDefault();
    });
    new ResizeObserver(requestDraw).observe(canvas);
}

async function launch() {
    try {
        const wasm = await import('./pkg/oxy_web.js');
        await wasm.default();
        BrowserSculpt = wasm.BrowserSculpt;
        viewport = new Viewport(canvas);
        sculpt = new BrowserSculpt();
        try {
            const savedAngle = localStorage.getItem(hardEdgeKey);
            if (savedAngle !== null && Number.isFinite(Number(savedAngle))) {
                sculpt.set_hard_edge_angle(Number(savedAngle));
            }
        } catch {
            // Use the default shading when browser storage is blocked.
        }
        hardEdgeAngle.value = sculpt.hard_edge_angle();
        hardEdgeAngle.disabled = false;
        showHardEdgeAngle();
        installProject('Untitled');
        wireControls();
        byId('frame').disabled = false;
        byId('version').textContent = `Web Preview 2 · ${wasm.version()}`;
        try {
            recovery = await openRecovery();
            showDraft(await recovery.read());
            scheduleRecovery();
        } catch (error) {
            announce(`Local recovery is unavailable. ${error.message || error}`, true);
        }
    } catch (error) {
        stageMessage.hidden = false;
        stageMessage.textContent = 'The browser preview could not start.';
        announce(String(error), true);
    }
}

launch();
