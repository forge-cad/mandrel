use std::time::Duration;

use tokio::{task::JoinHandle, time::Instant};

const IDLE_WINDOW: Duration = Duration::from_secs(60);

#[derive(Default)]
pub(super) struct Activity {
	connections: usize,
	linger: Option<JoinHandle<()>>,
}

impl Activity {
	pub(super) fn connected(&mut self) {
		self.connections += 1;
		if let Some(linger) = self.linger.take() {
			linger.abort();
		}
	}

	pub(super) fn disconnected(&mut self, spawn: impl FnOnce(Instant) -> Option<JoinHandle<()>>) {
		self.connections -= 1;
		if self.connections == 0 {
			self.linger = spawn(Instant::now() + IDLE_WINDOW);
		}
	}
}

#[cfg(test)]
mod tests {
	use super::{Activity, Duration, Instant, JoinHandle};
	use tokio::time::sleep_until;

	fn spawn_linger(deadline: Instant) -> Option<JoinHandle<()>> {
		Some(tokio::spawn(sleep_until(deadline)))
	}

	#[tokio::test(start_paused = true)]
	async fn only_the_last_disconnect_starts_a_fresh_sixty_second_window() {
		let mut activity = Activity::default();
		activity.connected();
		activity.connected();
		activity.disconnected(|_| panic!("another client is still connected"));
		activity.disconnected(spawn_linger);
		let original = activity.linger.as_ref().unwrap().abort_handle();

		let almost_expired = Duration::from_secs(59);
		tokio::time::advance(almost_expired).await;
		assert!(!original.is_finished());
		activity.connected();
		tokio::task::yield_now().await;
		assert!(original.is_finished());

		activity.disconnected(spawn_linger);
		let disconnected_at = Instant::now();
		tokio::time::advance(almost_expired).await;
		let final_linger = activity.linger.take().unwrap();
		assert!(!final_linger.is_finished());
		final_linger.await.unwrap();
		assert_eq!(disconnected_at.elapsed(), Duration::from_secs(60));
	}
}
