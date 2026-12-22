use super::coerce::parse_bool;
use super::ScalarType;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Inferred {
    Empty,
    Int,
    Float,
    Bool,
    String,
}

impl Inferred {
    fn classify(sample: &str) -> Self {
        let trimmed = sample.trim();
        if trimmed.parse::<i64>().is_ok() {
            Self::Int
        } else if trimmed.parse::<f64>().is_ok() {
            Self::Float
        } else if parse_bool(trimmed).is_some() {
            Self::Bool
        } else {
            Self::String
        }
    }

    fn join(self, next: Self) -> Self {
        match (self, next) {
            (Self::String, _) | (_, Self::String) => Self::String,
            (Self::Empty, other) | (other, Self::Empty) => other,
            (Self::Int, Self::Int) => Self::Int,
            (Self::Int | Self::Float, Self::Int | Self::Float) => Self::Float,
            (Self::Bool, Self::Bool) => Self::Bool,
            _ => Self::String,
        }
    }

    fn step(self, sample: &str) -> Self {
        self.join(Self::classify(sample))
    }

    fn into_scalar_type(self) -> ScalarType {
        match self {
            Self::Int => ScalarType::Int,
            Self::Float => ScalarType::Float,
            Self::Bool => ScalarType::Bool,
            Self::Empty | Self::String => ScalarType::String,
        }
    }
}

pub(crate) fn infer<'a>(samples: impl Iterator<Item = &'a str>) -> ScalarType {
    let mut state = Inferred::Empty;
    for s in samples.filter(|s| !s.is_empty()) {
        state = state.step(s);
        if state == Inferred::String {
            break;
        }
    }
    state.into_scalar_type()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inferred_lattice_transitions_and_early_exit() {
        assert_eq!(Inferred::Empty.step("42"), Inferred::Int);
        assert_eq!(Inferred::Empty.step("3.5"), Inferred::Float);
        assert_eq!(Inferred::Empty.step("TRUE"), Inferred::Bool);
        assert_eq!(Inferred::Empty.step("abc"), Inferred::String);
        assert_eq!(Inferred::Int.step("7"), Inferred::Int);
        assert_eq!(Inferred::Int.step("1.5"), Inferred::Float);
        assert_eq!(Inferred::Int.step("true"), Inferred::String);
        assert_eq!(Inferred::Float.step("7"), Inferred::Float);
        assert_eq!(Inferred::Float.step("2.5"), Inferred::Float);
        assert_eq!(Inferred::Float.step("false"), Inferred::String);
        assert_eq!(Inferred::Bool.step("False"), Inferred::Bool);
        assert_eq!(Inferred::Bool.step("1"), Inferred::String);
        assert_eq!(Inferred::String.step("1"), Inferred::String);
        assert_eq!(Inferred::String.join(Inferred::Empty), Inferred::String);

        assert_eq!(infer(["", ""].into_iter()), ScalarType::String);
        assert_eq!(infer(["1", "2", ""].into_iter()), ScalarType::Int);
        assert_eq!(infer(["1", "2.5"].into_iter()), ScalarType::Float);
        assert_eq!(infer(["2.5", "1"].into_iter()), ScalarType::Float);
        assert_eq!(infer(["true", "false"].into_iter()), ScalarType::Bool);
        assert_eq!(infer(["true", "1"].into_iter()), ScalarType::String);

        let mut pulled = 0usize;
        let stream = ["1", "oops", "2", "3"].into_iter().inspect(|_| pulled += 1);
        assert_eq!(infer(stream), ScalarType::String);
        assert_eq!(pulled, 2);
    }
}
