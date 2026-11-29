use std::{cell::Cell, rc::Rc};

use adw::prelude::*;
use rufin_core::artwork::ArtworkBinding;

use super::ArtworkState;
use super::ArtworkTile;

#[derive(Clone)]
pub struct CoverGroupProjection {
    /// The group's square; its single cover gives what it holds that cover's shape.
    slot: super::CoverSlot,
    stack: gtk::Stack,
    single: ArtworkTile,
    quadrants: Rc<Vec<ArtworkTile>>,
    size: Rc<Cell<i32>>,
    render_size: i32,
}

impl CoverGroupProjection {
    /// Calls `shown` with each texture the group shows: its single cover or its first quadrant.
    pub fn connect_texture(&self, shown: Rc<dyn Fn(&gtk::gdk::Texture)>) {
        self.single.connect_texture(Rc::clone(&shown));
        if let Some(first) = self.quadrants.first() {
            first.connect_texture(shown);
        }
    }

    pub fn widget(&self) -> gtk::Widget {
        self.slot.clone().upcast()
    }

    /// Styles the group's frame: its single cover's and its mosaic's.
    pub fn add_css_class(&self, class: &str) {
        self.single.area.add_css_class(class);
        if let Some(grid) = self.stack.child_by_name("grid") {
            grid.add_css_class(class);
        }
    }

    /// The group's square, to wrap the group in a page's own widgets.
    pub fn slot(&self) -> super::CoverSlot {
        self.slot.clone()
    }

    /// Lets the group's single cover play when it is animated. Mosaic quadrants stay still.
    pub fn set_animated(&self, animated: bool) {
        self.single.set_animated(animated);
    }

    pub fn replace(&self, shell: &Rc<ArtworkState>, artwork: &[ArtworkBinding]) {
        if artwork.len() <= 1 {
            for tile in self.quadrants.iter() {
                shell.clear_artwork_tile(tile);
            }
            shell.bind_artwork_tile(
                &self.single,
                artwork.first().cloned().unwrap_or_else(ArtworkBinding::new),
                self.render_size,
            );
            self.stack.set_visible_child_name("single");
            return;
        }

        shell.clear_artwork_tile(&self.single);
        let cell_size = (self.render_size / 2).max(1);
        for (index, tile) in self.quadrants.iter().enumerate() {
            shell.bind_artwork_tile(tile, artwork[index % artwork.len()].clone(), cell_size);
        }
        self.stack.set_visible_child_name("grid");
    }

    pub fn clear(&self, shell: &Rc<ArtworkState>) {
        shell.clear_artwork_tile(&self.single);
        for tile in self.quadrants.iter() {
            shell.clear_artwork_tile(tile);
        }
    }

    pub fn resize(&self, size: i32) {
        let size = size.max(1);
        if self.size.replace(size) == size {
            return;
        }
        // A group that fills what its page gives it takes no size of its own.
        if self.slot.size() > 0 {
            self.slot.set_size(size);
        }
        self.single.set_square_size(size);
        let cell_size = (size / 2).max(1);
        for tile in self.quadrants.iter() {
            tile.set_square_size(cell_size);
        }
    }
}

impl ArtworkState {
    pub fn cover_group_projection_for_artwork(
        self: &Rc<Self>,
        artwork: &[ArtworkBinding],
        size: i32,
        render_size: i32,
        mosaic: bool,
    ) -> CoverGroupProjection {
        let render_size = render_size.max(1);
        self.cover_group_projection(artwork, Some(size.max(1)), render_size, mosaic)
    }

    pub fn elastic_cover_group_projection_for_artwork(
        self: &Rc<Self>,
        artwork: &[ArtworkBinding],
        render_size: i32,
        mosaic: bool,
    ) -> CoverGroupProjection {
        self.cover_group_projection(artwork, None, render_size.max(1), mosaic)
    }

    fn cover_group_projection(
        self: &Rc<Self>,
        artwork: &[ArtworkBinding],
        size: Option<i32>,
        render_size: i32,
        mosaic: bool,
    ) -> CoverGroupProjection {
        let slot = super::CoverSlot::new(size);
        let stack = gtk::Stack::new();
        slot.set_child(&stack);

        let single = ArtworkTile::new_elastic_square();
        single.share_shape(&slot);
        stack.add_named(&single.widget(), Some("single"));

        let grid = gtk::Grid::new();
        grid.add_css_class("cover-tile");
        grid.add_css_class("cover-mosaic");
        grid.add_css_class("card");
        grid.set_overflow(gtk::Overflow::Hidden);
        grid.set_row_homogeneous(true);
        grid.set_column_homogeneous(true);
        grid.set_hexpand(true);
        grid.set_vexpand(true);
        let quadrants = Rc::new(
            (0..if mosaic { 4 } else { 0 })
                .map(|index| {
                    let tile = ArtworkTile::new_elastic_square();
                    tile.keep_square();
                    grid.attach(&tile.widget(), (index % 2) as i32, (index / 2) as i32, 1, 1);
                    tile
                })
                .collect::<Vec<_>>(),
        );
        stack.add_named(&grid, Some("grid"));
        if let Some(size) = size {
            single.set_square_size(size);
            for tile in quadrants.iter() {
                tile.set_square_size((size / 2).max(1));
            }
        }

        let projection = CoverGroupProjection {
            slot,
            stack,
            single,
            quadrants,
            size: Rc::new(Cell::new(size.unwrap_or(1))),
            render_size,
        };
        projection.replace(self, artwork);
        projection
    }
}
