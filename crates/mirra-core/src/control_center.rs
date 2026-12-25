//! Working the iPhone's Control Center by touch, where it is not seen or not named.

use crate::{InputBackend, Point, Result};

/// Parts of the upright screen's width and height.
pub type Spot = (f64, f64);

/// The first receiver in the Screen Mirroring list, which stands in the middle of the screen.
/// Right for up to five receivers.
pub const FIRST_RECEIVER: Spot = (0.5, 0.44);
/// Below the list of receivers and what Control Center shows, above the edge that leads Home. The
/// first touch closes the list and a second one Control Center, back to what was open before.
pub const OUTSIDE: Spot = (0.5, 0.9);

async fn at(input: &dyn InputBackend, (x, y): Spot) -> Result<Point> {
    let size = input.screen_size().await?;
    Ok(Point::new(x * size.width as f64, y * size.height as f64))
}

/// Swipes down from the top right corner.
pub async fn open(input: &dyn InputBackend) -> Result<()> {
    let (from, to) = (
        at(input, (0.92, 0.0)).await?,
        at(input, (0.92, 0.45)).await?,
    );
    input.drag(from, to, 250).await
}

pub async fn touch(input: &dyn InputBackend, spot: Spot) -> Result<()> {
    input.tap(at(input, spot).await?).await
}
