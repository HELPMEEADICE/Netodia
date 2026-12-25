use super::{BACKGROUND, paint};

#[test]
fn peek_centres_the_logo_on_an_opaque_client_sized_background() {
    for (width, height) in [(321, 180), (180, 321)] {
        let mut bits = vec![0; (width * height * 4) as usize];
        paint(&mut bits, width, height);
        let mut visible = 0;
        for (index, pixel) in bits.chunks_exact(4).enumerate() {
            assert_eq!(pixel[3], 255);
            if pixel != BACKGROUND {
                let x = index % width as usize;
                let y = index / width as usize;
                assert!(x.abs_diff(width as usize / 2) <= 30);
                assert!(y.abs_diff(height as usize / 2) <= 30);
                visible += 1;
            }
        }
        assert!(visible > 0);
    }
}

#[test]
fn peek_fits_a_single_pixel_client() {
    let mut bits = [0; 4];
    paint(&mut bits, 1, 1);
    assert_eq!(bits[3], 255);
}
