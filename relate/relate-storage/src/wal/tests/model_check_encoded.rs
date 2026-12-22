use kla::{Disabled, Explore, Fair, Machine, Property};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum OpsStage {
    Encoded { body_len: u16, encode_cap: u16 },
    Stamped { body_len: u16, header_len: u16 },
    Admitted { frame_len: u16 },
    Refused { frame_len: u16 },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct EncodedOpsModel {
    stage: OpsStage,
    store_cap: u16,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum EncodedEvent {
    Stamp { header_len: u16 },
    CheckCap,
}

impl EncodedEvent {
    const HEADER_LENS: [u16; 3] = [29, 48, 67];

    fn push_all(out: &mut Vec<Self>) {
        // Exhaustiveness anchor: adding a new `EncodedEvent` variant breaks compilation here.
        let sample = Self::CheckCap;
        match sample {
            Self::Stamp { .. } | Self::CheckCap => {}
        }
        for header_len in Self::HEADER_LENS {
            out.push(Self::Stamp { header_len });
        }
        out.push(Self::CheckCap);
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum EncodedOutput {
    ExposedPayload { frame_len: u16 },
    RefusedCap,
}

impl Machine for EncodedOpsModel {
    type Event = EncodedEvent;
    type Output = EncodedOutput;

    fn step(
        &mut self,
        event: Self::Event,
        out: &mut Vec<Self::Output>,
    ) -> std::result::Result<(), Disabled> {
        match (self.stage, event) {
            (
                OpsStage::Encoded {
                    body_len,
                    encode_cap,
                },
                EncodedEvent::Stamp { header_len },
            ) if body_len + header_len <= encode_cap => {
                self.stage = OpsStage::Stamped {
                    body_len,
                    header_len,
                };
                Ok(())
            }
            (
                OpsStage::Stamped {
                    body_len,
                    header_len,
                },
                EncodedEvent::CheckCap,
            ) => {
                let frame_len = body_len + header_len;
                if frame_len > self.store_cap {
                    self.stage = OpsStage::Refused { frame_len };
                    out.push(EncodedOutput::RefusedCap);
                } else {
                    self.stage = OpsStage::Admitted { frame_len };
                    out.push(EncodedOutput::ExposedPayload { frame_len });
                }
                Ok(())
            }
            _ => Err(Disabled),
        }
    }

    fn invariant(&self) -> std::result::Result<(), &'static str> {
        match self.stage {
            OpsStage::Admitted { frame_len } if frame_len > self.store_cap => {
                Err("AdmittedFrameExceedsStoreCap")
            }
            OpsStage::Refused { frame_len } if frame_len <= self.store_cap => {
                Err("RefusedFrameWithinStoreCap")
            }
            OpsStage::Stamped { header_len: 0, .. } => Err("StampedWithoutHeader"),
            _ => Ok(()),
        }
    }
}

impl Explore for EncodedOpsModel {
    fn events(&self, out: &mut Vec<Self::Event>) {
        EncodedEvent::push_all(out);
    }

    fn transition(
        &self,
        _event: &Self::Event,
        _next: &Self,
        out: &[Self::Output],
    ) -> std::result::Result<(), &'static str> {
        if matches!(self.stage, OpsStage::Encoded { .. })
            && out
                .iter()
                .any(|o| matches!(o, EncodedOutput::ExposedPayload { .. }))
        {
            return Err("PayloadExposedBeforeStamp");
        }
        Ok(())
    }

    fn quiet(&self) -> std::result::Result<(), &'static str> {
        match self.stage {
            OpsStage::Admitted { .. } | OpsStage::Refused { .. } => Ok(()),
            OpsStage::Encoded { .. } | OpsStage::Stamped { .. } => Err("UnresolvedEncodedOps"),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum EncodedFairClass {
    Progress,
}

impl Fair for EncodedOpsModel {
    type Class = EncodedFairClass;

    fn fairness(&self, _event: &Self::Event) -> Option<Self::Class> {
        Some(EncodedFairClass::Progress)
    }

    fn strong(_class: &Self::Class) -> bool {
        false
    }
}

#[test]
fn encoded_to_stamped_model_checks_header_cap_boundary() {
    for body_len in [50u16, 80, 100, 120] {
        let init = EncodedOpsModel {
            stage: OpsStage::Encoded {
                body_len,
                encode_cap: 512,
            },
            store_cap: 128,
        };
        kla::checker(init).exact().check().unwrap();
        let props = [Property::eventually(
            "ResolvesToAdmittedOrRefused",
            |m: &EncodedOpsModel| {
                matches!(
                    m.stage,
                    OpsStage::Admitted { .. } | OpsStage::Refused { .. }
                )
            },
        )];
        kla::checker(init).exact().live(&props).unwrap();
    }

    let boundary = EncodedOpsModel {
        stage: OpsStage::Encoded {
            body_len: 100,
            encode_cap: 512,
        },
        store_cap: 128,
    };
    let refused_witness = kla::checker(boundary)
        .exact()
        .find(|m, _| matches!(m.stage, OpsStage::Refused { frame_len: 129 }))
        .unwrap();
    assert!(refused_witness.is_some());

    let split = EncodedOpsModel {
        stage: OpsStage::Encoded {
            body_len: 80,
            encode_cap: 512,
        },
        store_cap: 128,
    };
    assert!(kla::checker(split)
        .exact()
        .find(|m, _| matches!(m.stage, OpsStage::Admitted { frame_len: 109 }))
        .unwrap()
        .is_some());
    assert!(kla::checker(split)
        .exact()
        .find(|m, _| matches!(m.stage, OpsStage::Refused { frame_len: 147 }))
        .unwrap()
        .is_some());
}
