//! The application: owns the window, the domain state, the per-module
//! runtime parts and the workers, and wires the feature modules together.
//!
//! Each feature module exposes `wire(app)` for its callbacks and refresh
//! functions that project [`AppState`] into its view model.

use crate::state::{AppConfig, AppState};
use crate::workers::{AnalysisWorker, WorkerEvent};
use crate::{
    AppWindow, browser, controller, decks, devices, engine, explorer, fx, mixer, player,
    deck_grid, preferences, recorder, sampler, shell, stems_model, update,
};
use crossbeam_channel::{Receiver, Sender, unbounded};
use od_devices::{DeviceManager, ManagerConfig};
use od_library::Library;
use slint::ComponentHandle;
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::{Duration, Instant};

/// Builds a Slint callback that runs `body` with a strong reference to the
/// app while it is alive: `handler!(app, |a, x: i32| a.do_it(x))`.
macro_rules! handler {
    ($app:expr, |$a:ident $(, $arg:ident : $t:ty)*| $body:expr) => {{
        let weak = std::rc::Rc::downgrade($app);
        move |$($arg: $t),*| {
            if let Some($a) = weak.upgrade() {
                #[allow(clippy::unused_unit)]
                {
                    $body;
                }
            }
        }
    }};
}
pub(crate) use handler;

pub struct App {
    pub ui: AppWindow,
    /// Domain state (library, browser, player, devices, explorer).
    pub(crate) state: RefCell<AppState>,
    /// Audio engine and host.
    pub(crate) engine: RefCell<engine::EngineHost>,
    /// Loaded tracks, stems and the deck view models.
    pub(crate) decks: RefCell<decks::Decks>,
    pub(crate) mixer: mixer::MixerView,
    /// The hot cue edit panel in Perform.
    pub(crate) cue_edit: crate::deck_craft::CueEditState,
    /// The planned set in Perform.
    pub(crate) plan: crate::set_plan::PlanState,
    pub(crate) lane_drag: crate::lane_drag::LaneDragState,
    /// Tempo FX panel rows and tap tempo.
    pub(crate) fx: fx::FxRuntime,
    /// Sampler slots, bank and panel rows.
    pub(crate) sampler: sampler::SamplerRuntime,
    /// Pattern Players, one per deck (CREATE kits, MX2 Pattern Player).
    pub(crate) pattern: crate::pattern::Runtime,
    pub(crate) recorder: RefCell<recorder::RecorderState>,
    pub(crate) controller: RefCell<controller::Controllers>,
    pub(crate) stick_check: RefCell<crate::stick_check::Running>,
    /// The library import under review (preview, result, undo).
    pub(crate) import_review: RefCell<crate::import::Review>,
    pub(crate) browser: browser::BrowserViews,
    pub(crate) explorer: explorer::ExplorerRuntime,
    /// Soulseek through the local soulseek-rs daemon (its connection).
    pub(crate) soulseek: RefCell<crate::soulseek::Runtime>,
    /// Beatport: the catalogue's account and, from block `BP-02`, its page.
    pub(crate) beatport: RefCell<crate::beatport::Runtime>,
    /// Spotify: his library, read to find its music in Soulseek.
    pub(crate) spotify: RefCell<crate::spotify::Runtime>,
    /// Automated tag cleaner background analysis worker & proposals.
    pub(crate) tag_cleaner: RefCell<crate::tag_cleaner::worker::TagCleanerRuntime>,
    pub(crate) device_manager: DeviceManager,
    pub(crate) analysis: AnalysisWorker,
    pub(crate) worker_tx: Sender<WorkerEvent>,
    /// The Preferences window, created when first opened.
    pub(crate) prefs: RefCell<preferences::Prefs>,
    /// Held keyboard actions (pitch bend): (action id, deck).
    pub(crate) held: RefCell<Vec<(String, usize)>>,
    /// Update check and install (SPEC §14.1).
    pub(crate) update: RefCell<update::UpdateRuntime>,
    /// The stem separation model: asked for, downloaded, repaired.
    pub(crate) stems_model: RefCell<stems_model::StemsModel>,
    /// DMX rig and show (SPEC §10.5).
    pub(crate) lighting: RefCell<crate::lighting::LightingRuntime>,
    /// The LIGHTING view detached into its own window.
    pub(crate) lighting_window: RefCell<Option<crate::LightingWindow>>,
    /// The booth view's window, once opened.
    pub(crate) booth_window: RefCell<Option<crate::BoothWindow>>,
    /// Club mode checklist (SPEC §10.3c).
    pub(crate) club: RefCell<crate::club::ClubRuntime>,
    /// Microphone / aux input.
    pub(crate) mic: RefCell<crate::mic::MicRuntime>,
    /// The first-start guide.
    pub(crate) first_start: RefCell<crate::first_start::Guide>,
    /// The guided controller setup (roadmap [13]).
    pub(crate) controller_setup: RefCell<crate::controller_setup::Runtime>,
    /// CREATE's picked note and its audio (roadmap [71]).
    pub(crate) create: RefCell<crate::create::Runtime>,
    worker_events: Receiver<WorkerEvent>,
    /// An "Added N tracks" notice stays on the status line until then:
    /// the "Analysis complete" of the tracks it brings must not replace it.
    notice_until: Cell<Option<Instant>>,
    tick_timer: slint::Timer,
}

impl App {
    pub fn new(config: AppConfig) -> anyhow::Result<Rc<Self>> {
        let lib = Library::open(&config.library_path)?;
        let state = AppState::new(lib, config);
        if state.settings.advanced.backup_on_start
            && (state.lib.backups().map(|b| b.is_empty()).unwrap_or(true)
                || state.lib.track_count()? > 0)
        {
            if let Err(e) = state.lib.backup_now("start") {
                tracing::warn!(error = %e, "start-up backup failed");
            }
        }
        let ui = AppWindow::new()?;
        shell::setup_window(&ui, &state.config, &state.settings);
        let (wtx, wrx) = unbounded();
        let analysis = AnalysisWorker::start(
            state.config.library_path.clone(),
            preferences::analysis_control(&state.settings, state.config.lite),
            wtx.clone(),
        );
        let device_manager =
            DeviceManager::start(ManagerConfig::new(state.config.library_path.clone()))?;
        let lighting = crate::lighting::LightingRuntime::load(crate::lighting::rig_path(
            &state.config.library_path,
        ));
        let app = Rc::new(App {
            ui,
            state: RefCell::new(state),
            prefs: RefCell::new(preferences::Prefs::default()),
            held: RefCell::new(Vec::new()),
            update: RefCell::new(update::UpdateRuntime::default()),
            stems_model: RefCell::new(stems_model::StemsModel::default()),
            lighting: RefCell::new(lighting),
            lighting_window: RefCell::new(None),
            booth_window: RefCell::new(None),
            club: RefCell::new(crate::club::ClubRuntime::default()),
            mic: RefCell::new(crate::mic::MicRuntime::default()),
            first_start: RefCell::new(crate::first_start::Guide::default()),
            controller_setup: RefCell::new(Default::default()),
            create: RefCell::new(Default::default()),
            engine: RefCell::new(engine::EngineHost::default()),
            decks: RefCell::new(decks::Decks::default()),
            mixer: mixer::MixerView::default(),
            cue_edit: Default::default(),
            plan: Default::default(),
            lane_drag: Default::default(),
            fx: fx::FxRuntime::default(),
            sampler: sampler::SamplerRuntime::default(),
            pattern: crate::pattern::Runtime::default(),
            recorder: RefCell::new(recorder::RecorderState::default()),
            controller: RefCell::new(controller::Controllers::default()),
            stick_check: RefCell::new(Default::default()),
            import_review: RefCell::new(Default::default()),
            browser: browser::BrowserViews::default(),
            explorer: explorer::ExplorerRuntime::default(),
            soulseek: RefCell::new(Default::default()),
            beatport: RefCell::new(Default::default()),
            spotify: RefCell::new(Default::default()),
            tag_cleaner: RefCell::new(Default::default()),
            device_manager,
            analysis,
            worker_tx: wtx,
            worker_events: wrx,
            notice_until: Cell::new(None),
            tick_timer: slint::Timer::default(),
        });
        app.bind_models();
        shell::wire(&app);
        browser::wire(&app);
        explorer::wire(&app);
        crate::soulseek::wire(&app);
        crate::beatport::wire(&app);
        crate::spotify::wire(&app);
        crate::tag_cleaner::worker::wire(&app);
        player::wire(&app);
        devices::wire(&app);
        crate::emergency::wire(&app);
        crate::queue::wire(&app);
        crate::dj_demo::run(&app);
        crate::perform_demo::run(&app);
        crate::routing::demo(&app);
        recorder::wire(&app);
        if !app.state.borrow().config.headless {
            controller::start(&app);
        }
        decks::wire(&app);
        deck_grid::wire(&app);
        crate::edit_in_prepare::wire(&app);
        shell::wire_window_chrome(&app);
        mixer::wire(&app);
        crate::deck_craft::wire(&app);
        crate::set_plan::wire(&app);
        fx::wire(&app);
        crate::key_mix::wire(&app);
        crate::lane_drag::wire(&app);
        sampler::wire(&app);
        preferences::wire(&app);
        crate::low_cpu::demo(&app);
        crate::appearance::wire(&app);
        crate::system_theme::wire();
        crate::gig::wire(&app);
        update::wire(&app);
        stems_model::wire(&app);
        crate::lighting::wire(&app);
        crate::club::wire(&app);
        crate::help::wire(&app);
        crate::touch::wire(&app);
        crate::mic::wire(&app);
        crate::first_start::wire(&app);
        crate::controller_setup::wire(&app);
        crate::deck_layout::wire(&app);
        crate::audio_health::wire(&app);
        crate::gig_check::wire(&app);
        crate::stick_check::wire(&app);
        engine::start(&app);
        crate::restore::wire(&app);
        crate::perform_lock::wire(&app);
        crate::phase::wire(&app);
        crate::booth::wire(&app);
        crate::create::wire(&app);
        crate::create::demo(&app);
        decks::autoload(&app);

        let _ = app.state.borrow_mut().lib.check_missing();
        shell::restore_view(&app);
        crate::lighting_remote::autostart(&app);
        if !app.state.borrow().config.headless {
            // The Soulseek daemon starts with the app when it is not running.
            crate::soulseek::opened_app(&app);
            crate::soulseek::connect(&app, true);
            // A stored Beatport token is renewed once, so a session that
            // expired is found out here and not the first time it is used.
            crate::beatport::resume(&app);
        }
        app.refresh_all();
        crate::covers::spawn_backfill(&app);
        if !app.state.borrow().config.headless {
            // New files in the stored music folders, found in the background.
            let library_path = app.state.borrow().config.library_path.clone();
            crate::workers::spawn_startup_scan(
                library_path,
                app.worker_tx.clone(),
                app.analysis.wake.clone(),
            );
            // Then, while the app runs: new files and moved files in them.
            let library_path = app.state.borrow().config.library_path.clone();
            crate::folder_watch::spawn_folder_watcher(
                library_path,
                app.worker_tx.clone(),
                app.analysis.wake.clone(),
            );
        }
        let weak = Rc::downgrade(&app);
        app.tick_timer.start(
            slint::TimerMode::Repeated,
            Duration::from_millis(250),
            move || {
                if let Some(app) = weak.upgrade() {
                    app.tick();
                }
            },
        );
        Ok(app)
    }

    /// Binds the persistent models to their properties once.
    fn bind_models(&self) {
        self.ui.set_tracks(self.browser.tracks.handle());
        self.ui
            .set_soulseek_rows(self.soulseek.borrow().rows.handle());
        self.ui
            .set_beatport_rows(self.beatport.borrow().rows.handle());
        self.ui
            .set_spotify_rows(self.spotify.borrow().rows.handle());
        self.ui.set_columns(self.browser.columns.handle());
        self.ui.set_channels(self.mixer.channels.handle());
        let d = self.decks.borrow();
        self.ui.set_decks(d.views.all.handle());
        self.ui.set_decks_left(d.views.left.handle());
        self.ui.set_decks_right(d.views.right.handle());
    }

    pub fn run(self: &Rc<Self>) -> anyhow::Result<()> {
        self.ui.run()?;
        if !self.state.borrow().config.headless {
            crate::soulseek::shutdown(self);
        }
        // Does not wait: the watcher thread ends on its own.
        crate::folder_watch::stop_folder_watcher();
        crate::restore::clean_exit(self);
        crate::perform_lock::release();
        // Stop the controller thread now: it lets go of the controllers and
        // turns the lights of HID units off.
        crate::controller::stop(self);
        shell::remember_view(self);
        update::apply_on_quit(self);
        Ok(())
    }

    pub(crate) fn refresh_all(&self) {
        self.state.borrow_mut().load_rows();
        browser::refresh_tree(self);
        browser::refresh_tracks(self);
        player::refresh_detail(self);
        devices::refresh(self);
        shell::refresh_status(self);
        recorder::refresh_list(self);
        explorer::refresh_tree(self);
        crate::soulseek::refresh(self);
    }

    /// Periodic work: worker progress, device events, outside changes.
    fn tick(&self) {
        // A track analysed may patch its row; the rest reload in full.
        let mut need_refresh = false;
        let mut need_full = false;
        for e in self.worker_events.try_iter() {
            match e {
                WorkerEvent::ImportProgress { done, total } => {
                    self.status(format!("Adding music: {done} of {total} files"))
                }
                WorkerEvent::ImportFinished { added, failed } => {
                    self.status(if failed > 0 {
                        format!("Added {added} tracks, {failed} files could not be read")
                    } else {
                        format!("Added {added} tracks")
                    });
                    self.notice_until
                        .set(Some(Instant::now() + Duration::from_secs(8)));
                    need_full = true;
                }
                WorkerEvent::TracksRemoved { removed } => {
                    self.status(format!("Removed {removed} tracks"));
                    self.notice_until
                        .set(Some(Instant::now() + Duration::from_secs(8)));
                    need_full = true;
                }
                WorkerEvent::AnalysisProgress { done, total } => {
                    self.state.borrow_mut().analysis = (done, total);
                    need_refresh = true;
                }
                WorkerEvent::AnalysisIdle => {
                    let was = self.state.borrow().analysis;
                    if was.1 > 0 {
                        self.state.borrow_mut().analysis = (0, 0);
                        // Analysing what was just added ends within seconds:
                        // the import notice keeps the line meanwhile.
                        if self.notice_until.get().is_none_or(|t| Instant::now() >= t) {
                            self.status("Analysis complete");
                        }
                        need_full = true;
                    }
                }
                WorkerEvent::Message(m) => self.status(m),
                WorkerEvent::SamplesDone => crate::first_start::samples_done(self),
                WorkerEvent::EncryptedImportStarted => crate::import::close_encrypted_dialog(self),
                WorkerEvent::ReviewedImportDone(r) => crate::import::review_done(self, r),
                WorkerEvent::EncryptedImportFailed(m) => {
                    self.ui.set_encrypted_import_busy(false);
                    self.ui.set_encrypted_import_error(m.into());
                }
            }
        }
        crate::appearance::tick(self);
        crate::system_theme::tick(self);
        crate::gig::tick(self);
        crate::first_start::tick(self);
        shell::tick_chrome(self);
        browser::tick(self);
        if !self.state.borrow().config.headless {
            update::poll(self);
        }
        stems_model::poll(self);
        crate::tag_cleaner::worker::poll(self);
        crate::stick_check::poll(self);
        if devices::poll(self) {
            need_full = true;
        }
        crate::emergency::tick(self);
        // Changes made through other connections (MCP server, od-cli).
        let changed = self.state.borrow().lib.external_change().unwrap_or(false);
        if need_full || ((changed || need_refresh) && !self.refresh_changed_tracks(false, !changed)) {
            self.refresh_library();
        }
    }
}
