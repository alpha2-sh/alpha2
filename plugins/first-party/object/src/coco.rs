//! Standard 80-class COCO label table for `YOLOX-Nano`.

pub const NUM_CLASSES: usize = 80;

// COCO 2017 detection categories in `YOLOX` output order.
pub const CLASSES: [&str; NUM_CLASSES] = [
    "person",
    "bicycle",
    "car",
    "motorcycle",
    "airplane",
    "bus",
    "train",
    "truck",
    "boat",
    "traffic light",
    "fire hydrant",
    "stop sign",
    "parking meter",
    "bench",
    "bird",
    "cat",
    "dog",
    "horse",
    "sheep",
    "cow",
    "elephant",
    "bear",
    "zebra",
    "giraffe",
    "backpack",
    "umbrella",
    "handbag",
    "tie",
    "suitcase",
    "frisbee",
    "skis",
    "snowboard",
    "sports ball",
    "kite",
    "baseball bat",
    "baseball glove",
    "skateboard",
    "surfboard",
    "tennis racket",
    "bottle",
    "wine glass",
    "cup",
    "fork",
    "knife",
    "spoon",
    "bowl",
    "banana",
    "apple",
    "sandwich",
    "orange",
    "broccoli",
    "carrot",
    "hot dog",
    "pizza",
    "donut",
    "cake",
    "chair",
    "couch",
    "potted plant",
    "bed",
    "dining table",
    "toilet",
    "tv",
    "laptop",
    "mouse",
    "remote",
    "keyboard",
    "cell phone",
    "microwave",
    "oven",
    "toaster",
    "sink",
    "refrigerator",
    "book",
    "clock",
    "vase",
    "scissors",
    "teddy bear",
    "hair drier",
    "toothbrush",
];

#[must_use]
pub fn class_id(name: &str) -> Option<usize> {
    CLASSES.iter().position(|&label| label == name)
}

#[must_use]
pub fn class_name(id: usize) -> Option<&'static str> {
    CLASSES.get(id).copied()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn coco_table_has_eighty_unique_names() {
        assert_eq!(CLASSES.len(), NUM_CLASSES);
        assert_eq!(class_id("person"), Some(0));
        assert_eq!(class_name(0), Some("person"));
        assert_eq!(class_id("toothbrush"), Some(79));
        assert_eq!(class_id("not-a-coco-class"), None);
        for (id, &name) in CLASSES.iter().enumerate() {
            assert_eq!(class_id(name), Some(id));
            assert_eq!(class_name(id), Some(name));
        }
    }
}
