use super::{Preview, ReadyPreview, Result, embedded_clips, framing::Bounds, sources};
use super::{
    ifp_bank_preview,
    motion_bank_preview::{Library, Playback},
};
use bevy::{animation::RepeatAnimation, camera::visibility::VisibilitySystems, prelude::*};
use dear_imgui_rs::{Condition, ListClipper, Ui, WindowFlags};
use std::{collections::BTreeMap, path::PathBuf, time::Instant};

#[derive(Clone, Copy, PartialEq, Eq)]
enum MotionSource {
    Embedded,
    Bank,
    Ifp,
}

#[derive(Resource)]
pub(crate) struct Gallery {
    root: PathBuf,
    open: bool,
    skin: usize,
    skin_query: String,
    skin_rows: Vec<usize>,
    motion_query: String,
    motion_choices: Vec<(MotionSource, usize, String)>,
    motion_rows: Vec<usize>,
    motion_row: usize,
    selected: usize,
    active: Option<usize>,
    rear: bool,
    playback: Playback,
    motions: MotionSource,
    library: Option<std::result::Result<Library, String>>,
    ifp: Option<std::result::Result<ifp_bank_preview::Library, String>>,
    preview: Option<Preview>,
    ready: Option<ReadyPreview>,
    loading_since: Option<Instant>,
    error: Option<String>,
}

pub(crate) fn install(app: &mut App, root: PathBuf) {
    ifp_bank_preview::affine_scene::install(app);
    app.insert_resource(Gallery {
        root,
        open: false,
        skin: 0,
        skin_query: String::new(),
        skin_rows: (0..sources().len()).collect(),
        motion_query: String::new(),
        motion_choices: Vec::new(),
        motion_rows: Vec::new(),
        motion_row: 0,
        selected: 0,
        active: None,
        rear: false,
        playback: Playback::default(),
        motions: MotionSource::Embedded,
        library: None,
        ifp: None,
        preview: None,
        ready: None,
        loading_since: None,
        error: None,
    })
    .add_observer(super::scene_ready)
    .add_systems(Update, tick)
    .add_systems(
        PostUpdate,
        frame_animated_view
            .after(ifp_bank_preview::affine_scene::ApplyExactPreview)
            .before(VisibilitySystems::UpdateFrusta),
    );
}

impl Gallery {
    pub(crate) fn open(&mut self) {
        self.open = true;
        self.error = None;
    }

    pub(crate) fn is_open(&self) -> bool {
        self.open
    }

    pub(crate) fn close(&mut self) {
        self.open = false;
    }

    pub(crate) fn draw(&mut self, ui: &Ui) {
        if !self.open {
            return;
        }
        let mut keep = true;
        ui.window("Скины и анимации###supplied-skin-gallery")
            .opened(&mut keep)
            .position([18.0, 60.0], Condition::FirstUseEver)
            .size([400.0, 295.0], Condition::FirstUseEver)
            .flags(WindowFlags::NO_SAVED_SETTINGS)
            .build(|| self.draw_controls(ui));
        if !keep {
            self.close();
        }
    }

    fn draw_skin_picker(&mut self, ui: &Ui) {
        let Some(combo) = ui.begin_combo("Скин", sources()[self.skin].id) else {
            return;
        };
        if ui
            .input_text("Поиск скина##supplied-skin-search", &mut self.skin_query)
            .build()
        {
            let query = self.skin_query.trim().to_ascii_lowercase();
            self.skin_rows.clear();
            self.skin_rows.extend(
                sources()
                    .iter()
                    .enumerate()
                    .filter_map(|(index, source)| source.id.contains(&query).then_some(index)),
            );
        }
        for row in ListClipper::new(self.skin_rows.len()).begin(ui).iter() {
            let index = self.skin_rows[row];
            if ui
                .selectable_config(sources()[index].id)
                .selected(index == self.skin)
                .build()
                && index != self.skin
            {
                self.choose_skin(index);
            }
        }
        if self.skin_rows.is_empty() {
            ui.text_disabled("Скины не найдены");
        }
        combo.end();
    }

    fn choose_skin(&mut self, index: usize) {
        self.skin = index;
        self.selected = 0;
        self.error = None;
        self.motions = MotionSource::Embedded;
        self.playback = Playback::default();
        self.motion_choices.clear();
        self.motion_row = 0;
    }

    fn draw_controls(&mut self, ui: &Ui) {
        self.draw_skin_picker(ui);
        ui.checkbox("Вид со спины", &mut self.rear);
        if let Some(error) = &self.error {
            ui.text_wrapped(error);
            if ui.button("Повторить загрузку") {
                self.error = None;
            }
            return;
        }
        if self.ready.is_none() {
            ui.text_disabled("Загрузка модели и движений…");
            return;
        }
        self.draw_motion_picker(ui);
        let duration = match self.motions {
            MotionSource::Bank => self
                .library
                .as_ref()
                .and_then(|lib| lib.as_ref().ok()?.duration()),
            MotionSource::Ifp => self
                .ifp
                .as_ref()
                .and_then(|lib| lib.as_ref().ok()?.duration()),
            MotionSource::Embedded => self
                .selected
                .checked_sub(1)
                .and_then(|i| self.ready.as_ref()?.nodes.get(i))
                .map(|&(_, duration)| duration),
        };
        let Some(duration) = duration else {
            return;
        };
        if duration == 0.0 {
            ui.text_disabled("Статическая поза");
            return;
        }
        if ui.button(if self.playback.paused {
            "Воспроизвести"
        } else {
            "Пауза"
        }) {
            self.playback.paused = !self.playback.paused;
        }
        ui.same_line();
        if ui.button("Сначала") {
            self.playback.seek = Some(0.0);
            self.playback.paused = false;
        }
        ui.same_line();
        ui.checkbox("Повтор", &mut self.playback.repeat);
        let mut position = self.playback.position.clamp(0.0, duration);
        if ui.slider("Время, с", 0.0, duration, &mut position) {
            self.playback.seek = Some(position);
            self.playback.paused = true;
        }
    }

    fn filter_motions(&mut self) {
        let query = self.motion_query.trim().to_lowercase();
        let ifp = self.ifp.as_ref().and_then(|library| library.as_ref().ok());
        let acl = self
            .library
            .as_ref()
            .and_then(|library| library.as_ref().ok());
        let alias_matches = |name: &str| motion_title(name).to_lowercase().contains(&query);
        self.motion_rows.clear();
        self.motion_rows
            .extend(self.motion_choices.iter().enumerate().filter_map(
                |(row, (source, index, title))| {
                    let matches = row == 0
                        || title.to_lowercase().contains(&query)
                        || match source {
                            MotionSource::Embedded => acl.is_some_and(|library| {
                                library.baked_names(title).any(alias_matches)
                            }),
                            MotionSource::Bank => acl.is_some_and(|library| {
                                library.additional_names(*index).any(alias_matches)
                            }),
                            MotionSource::Ifp => ifp.is_some_and(|library| {
                                library.additional_names(*index).any(alias_matches)
                            }),
                        };
                    matches.then_some(row)
                },
            ));
    }

    fn load_motion_picker(&mut self) {
        let skin = &sources()[self.skin];
        let bank = self
            .library
            .get_or_insert_with(|| Library::open(&self.root).map_err(|error| error.to_string()));
        let mut choices = Vec::new();
        for (index, &name) in embedded_clips(skin).iter().enumerate() {
            choices.push((MotionSource::Embedded, index + 1, name.to_owned()));
        }
        match bank {
            Ok(library) => choices.extend(library.entries(skin.has_embedded_clips()).map(
                |(index, path)| {
                    (
                        MotionSource::Bank,
                        index,
                        path.rsplit('/').next().unwrap_or(path).to_owned(),
                    )
                },
            )),
            Err(error) => warn!("Загрузка анимаций: {error}"),
        }
        if skin.supports_ifp() {
            let ifp = self.ifp.get_or_insert_with(|| {
                ifp_bank_preview::Library::open(&self.root).map_err(|error| error.to_string())
            });
            match ifp {
                Ok(library) => choices.extend(
                    library
                        .entries(skin.has_embedded_clips())
                        .map(|(index, name)| (MotionSource::Ifp, index, name.to_owned())),
                ),
                Err(error) => warn!("Загрузка анимаций: {error}"),
            }
        }
        for (_, _, title) in &mut choices {
            *title = motion_title(title).to_owned();
        }
        choices.sort_by_cached_key(|(_, _, name)| name.to_lowercase());
        let mut occurrences = BTreeMap::new();
        for (_, _, title) in &mut choices {
            let count = occurrences.entry(title.to_lowercase()).or_insert(0_usize);
            *count += 1;
            if *count > 1 {
                title.push_str(&format!(" · Вариант {count}"));
            }
        }
        self.motion_choices
            .push((MotionSource::Embedded, 0, "Исходная поза".into()));
        self.motion_choices.extend(choices);
        self.filter_motions();
    }

    fn draw_motion_picker(&mut self, ui: &Ui) {
        if self.motion_choices.is_empty() {
            return;
        }
        let edited = ui
            .input_text("Поиск движения", &mut self.motion_query)
            .build();
        if edited {
            self.filter_motions();
        }
        let mut chosen = None;
        let popup = ui.begin_combo("Движение", &self.motion_choices[self.motion_row].2);
        if let Some(combo) = popup {
            for visible in ListClipper::new(self.motion_rows.len()).begin(ui).iter() {
                let row = self.motion_rows[visible];
                if ui
                    .selectable_config(format!("{}##motion-{row}", self.motion_choices[row].2))
                    .selected(row == self.motion_row)
                    .build()
                {
                    chosen = Some(row);
                }
            }
            combo.end();
        }
        if let Some(row) = chosen {
            self.choose_motion(row);
        }
    }

    fn choose_motion(&mut self, row: usize) {
        self.motion_row = row;
        let (source, index, _) = self.motion_choices[row];
        self.motions = source;
        self.playback = Playback::default();
        match source {
            MotionSource::Embedded => self.selected = index,
            MotionSource::Bank => {
                if let Some(Ok(library)) = &mut self.library {
                    self.playback.repeat = library.select(index);
                }
            }
            MotionSource::Ifp => {
                if let Some(Ok(library)) = &mut self.ifp {
                    library.select(index);
                }
            }
        }
    }

    fn unload(&mut self, world: &mut World) {
        if let Some(preview) = self.preview.take() {
            world.despawn(preview.owner);
        }
        self.ready = None;
        self.active = None;
        if let Some(Ok(library)) = &mut self.library {
            library.stop();
        }
        if let Some(Ok(library)) = &mut self.ifp {
            library.stop();
        }
        self.playback.seek = None;
        self.playback.position = 0.0;
        self.loading_since = None;
    }

    fn advance(&mut self, world: &mut World) -> Result {
        let source = &sources()[self.skin];
        if self
            .preview
            .as_ref()
            .is_some_and(|preview| preview.id != source.id)
        {
            self.unload(world);
        }
        let preview = match &self.preview {
            Some(preview) => preview,
            None => {
                let bounds = super::load_bounds(&self.root, source)?;
                self.preview = Some(super::spawn(world, source, bounds));
                self.loading_since = Some(Instant::now());
                return Ok(());
            }
        };
        let aspect = match world.get::<Projection>(preview.camera) {
            Some(Projection::Perspective(camera)) if camera.aspect_ratio > 0.0 => {
                camera.aspect_ratio
            }
            _ => super::framing::DEFAULT_ASPECT,
        };
        let view = preview
            .bounds
            .view(super::view(self.rear, source), self.rear, aspect);
        *world
            .get_mut::<Transform>(preview.camera)
            .ok_or("Камера скина недоступна")? = view;

        if self.ready.is_none() {
            if preview.poll_scene(world)? {
                self.ready = Some(super::prepare(
                    world,
                    source,
                    &preview.asset,
                    preview.scene,
                )?);
            } else if self
                .loading_since
                .is_some_and(|since| since.elapsed().as_secs() >= 15)
            {
                return Err("Не удалось загрузить скин".into());
            }
            return Ok(());
        }
        let ready = self.ready.as_ref().ok_or("Нет загруженной позы скина")?;
        if self.motions != MotionSource::Bank
            && let Some(Ok(library)) = &mut self.library
            && library.stop()
        {
            ready.restore_bind(world)?;
        }
        if self.motions != MotionSource::Ifp
            && let Some(Ok(library)) = &mut self.ifp
            && library.stop()
        {
            ready.restore_bind(world)?;
        }
        if self.motions != MotionSource::Embedded {
            if self.active.take().is_some() {
                world
                    .get_mut::<AnimationPlayer>(ready.player)
                    .ok_or("Проигрыватель скина недоступен")?
                    .stop_all();
                ready.restore_bind(world)?;
            }
            let offset = match self.motions {
                MotionSource::Bank => {
                    let library = self.library.get_or_insert_with(|| {
                        Library::open(&self.root).map_err(|error| error.to_string())
                    });
                    match library {
                        Ok(library) => {
                            library.update(world, ready, preview.scene, &mut self.playback)?
                        }
                        Err(_) => Vec3::ZERO,
                    }
                }
                MotionSource::Ifp => {
                    let library = self.ifp.get_or_insert_with(|| {
                        ifp_bank_preview::Library::open(&self.root)
                            .map_err(|error| error.to_string())
                    });
                    match library {
                        Ok(library) => library.update(
                            world,
                            preview.scene,
                            ready,
                            source,
                            &mut self.playback,
                        )?,
                        Err(_) => Vec3::ZERO,
                    }
                }
                MotionSource::Embedded => Vec3::ZERO,
            };
            world
                .get_mut::<Transform>(preview.camera)
                .ok_or("Камера скина недоступна")?
                .translation += offset;
            return Ok(());
        }
        let Some(&(node, duration)) = self
            .selected
            .checked_sub(1)
            .and_then(|i| ready.nodes.get(i))
        else {
            if self.active.take().is_some() {
                world
                    .get_mut::<AnimationPlayer>(ready.player)
                    .ok_or("Проигрыватель скина недоступен")?
                    .stop_all();
                ready.restore_bind(world)?;
            }
            return Ok(());
        };
        let mut player = world
            .get_mut::<AnimationPlayer>(ready.player)
            .ok_or("Проигрыватель скина недоступен")?;
        if self.active != Some(self.selected) {
            player.stop_all().start(node);
            self.active = Some(self.selected);
        }
        let active = player
            .animation_mut(node)
            .ok_or("Нет выбранного движения")?;
        if duration == 0.0 {
            active.pause();
            self.playback.position = 0.0;
            return Ok(());
        }
        let restart =
            active.is_finished() && (!self.playback.paused || self.playback.seek.is_some());
        if restart {
            active.replay();
        }
        active.set_repeat(if self.playback.repeat {
            RepeatAnimation::Forever
        } else {
            RepeatAnimation::Never
        });
        if let Some(seek) = self.playback.seek.take() {
            active.set_seek_time(seek.clamp(0.0, duration));
        }
        if self.playback.paused {
            active.pause();
        } else {
            active.resume();
        }
        if active.is_finished() {
            self.playback.paused = true;
        }
        self.playback.position = active.seek_time();
        Ok(())
    }
}

fn tick(world: &mut World) {
    world.resource_scope(|world, mut gallery: Mut<Gallery>| {
        if !gallery.open {
            gallery.unload(world);
            gallery.library = None;
            gallery.ifp = None;
            gallery.motion_choices.clear();
            gallery.motion_rows.clear();
            gallery.motion_row = 0;
            gallery.selected = 0;
            gallery.motions = MotionSource::Embedded;
        } else if gallery.error.is_none()
            && let Err(error) = gallery.advance(world)
        {
            gallery.unload(world);
            gallery.error = Some(error.to_string());
        } else if gallery.ready.is_some() && gallery.motion_choices.is_empty() {
            gallery.load_motion_picker();
        }
    });
}

fn frame_animated_view(world: &mut World) {
    world.resource_scope(|world, mut gallery: Mut<Gallery>| {
        if !gallery.open || gallery.motions != MotionSource::Ifp || gallery.error.is_some() {
            return;
        }
        if let (Some(preview), Some(ready)) = (&gallery.preview, &gallery.ready)
            && let Err(error) = fit_view(world, preview, ready)
        {
            gallery.error = Some(error.to_string());
        }
    });
}

fn fit_view(world: &mut World, preview: &Preview, ready: &ReadyPreview) -> Result {
    let parent = *world
        .get::<GlobalTransform>(preview.owner)
        .ok_or("Нет родителя камеры скина")?;
    let preferred = *world
        .get::<Transform>(preview.camera)
        .ok_or("Нет ракурса скина")?;
    let Some(Projection::Perspective(projection)) = world.get::<Projection>(preview.camera) else {
        return Err("Нет перспективы камеры сыгранной позы".into());
    };
    let aspect = projection.aspect_ratio;
    if !aspect.is_finite() || aspect <= 0.0 {
        return Err("Некорректное соотношение сторон кадра скина".into());
    }
    let bounds =
        Bounds::from_skinned_pose(world, &ready.mesh_entities, parent.to_matrix().inverse())?;
    let fitted = bounds.animated_view(preferred, aspect);
    *world
        .get_mut::<Transform>(preview.camera)
        .ok_or("Нет ракурса скина")? = fitted;
    // Bevy уже обновил мировые координаты. До отсечения объектов нужно поправить и их.
    *world
        .get_mut::<GlobalTransform>(preview.camera)
        .ok_or("Нет мировой камеры скина")? = parent.mul_transform(fitted);
    Ok(())
}

fn motion_title(name: &str) -> &str {
    let title = name.trim_matches(|c: char| c.is_whitespace() || matches!(c, '_' | '-' | '.'));
    if title.is_empty() {
        "Движение"
    } else {
        title
    }
}
