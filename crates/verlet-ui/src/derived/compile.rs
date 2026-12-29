use super::{
    Alignment, Binary, Difference, Domain, Error, Formula, Join, Kind, MAX_DEPTH, Node, Number,
    Numeric, Op, Output, Program, Unary,
    parser::{Token, parse},
};
use crate::HISTORY_US;
use indexmap::IndexMap;
use verlet_core::{Descriptor, ScalarType, Type};

struct Parsed<'a> {
    formula: Formula<'a>,
    tokens: Vec<Token>,
}

impl Program {
    /// Validate all definitions and resolve references, including forward references.
    ///
    /// # Errors
    /// Rejects ambiguous names, invalid syntax, cycles, unsupported arithmetic,
    /// incompatible units or drivers, and expressions exceeding the desktop limits.
    pub fn compile(
        inputs: &[(&str, &Descriptor)],
        definitions: &[(&str, &str)],
    ) -> Result<Self, Error> {
        let definitions: Vec<_> = definitions
            .iter()
            .map(|&(key, expr)| Formula::new(key, expr))
            .collect();
        Self::build(inputs, &definitions, IndexMap::new())
    }

    /// Compile formulas with explicit input domains and driver choices.
    ///
    /// # Errors
    /// Checks the same expression rules as [Self::compile], plus domain equality,
    /// driver membership, alignment overrides and the combined history budget.
    pub fn compile_aligned(
        inputs: &[(&str, &Descriptor, Domain)],
        definitions: &[Formula<'_>],
    ) -> Result<Self, Error> {
        let raw: Vec<_> = inputs.iter().map(|&(key, desc, _)| (key, desc)).collect();
        let domains = inputs
            .iter()
            .map(|&(key, _, domain)| (key.to_owned(), domain))
            .collect();
        Self::build(&raw, definitions, domains)
    }

    fn build(
        inputs: &[(&str, &Descriptor)],
        definitions: &[Formula<'_>],
        domains: IndexMap<String, Domain>,
    ) -> Result<Self, Error> {
        let mut program = Self {
            domains,
            joins: Vec::new(),
            nodes: Vec::new(),
            inputs: IndexMap::new(),
            outputs: IndexMap::new(),
        };
        if definitions.len() > 32 {
            return Err(Error::Input("at most 32 definitions are allowed".into()));
        }
        let mut raw = IndexMap::new();
        for &(name, desc) in inputs {
            if name.trim().is_empty() || raw.insert(name, desc).is_some() {
                return Err(invalid_key(name));
            }
        }
        let mut parsed = IndexMap::new();
        for &formula in definitions {
            let name = formula.key;
            if name.trim().is_empty() || raw.contains_key(name) || parsed.contains_key(name) {
                return Err(invalid_key(name));
            }
            let tokens = parse(formula.expression).map_err(|message| Error::Definition {
                key: name.into(),
                message,
            })?;
            parsed.insert(name, Parsed { formula, tokens });
        }
        for name in parsed.keys() {
            program.resolve(name, &raw, &parsed, &mut Vec::new())?;
        }
        Ok(program)
    }

    fn resolve<'a>(
        &mut self,
        name: &'a str,
        raw: &IndexMap<&str, &Descriptor>,
        parsed: &'a IndexMap<&str, Parsed<'_>>,
        path: &mut Vec<&'a str>,
    ) -> Result<(), Error> {
        if self.outputs.contains_key(name) {
            return Ok(());
        }
        let error = |message| Error::Definition {
            key: name.into(),
            message,
        };
        if let Some(start) = path.iter().position(|k| *k == name) {
            return Err(error(format!(
                "dependency cycle: {} → {name}",
                path[start..].join(" → ")
            )));
        }
        path.push(name);
        let Parsed { formula, tokens } = &parsed[name];
        for token in tokens {
            if let Token::Reference(key) = token
                && parsed.contains_key(key.as_str())
            {
                self.resolve(key, raw, parsed, path)?;
            }
        }
        path.pop();
        let mut references = Vec::new();
        let mut inputs = Vec::new();
        let mut timelines = IndexMap::new();
        for token in tokens {
            let Token::Reference(key) = token else {
                continue;
            };
            if references.contains(key) {
                continue;
            }
            references.push(key.clone());
            let id = self.reference(key, raw).map_err(error)?;
            let timeline = self.nodes[id].driver.expect("reference has a timeline");
            let raw_key = self
                .inputs
                .get_index(timeline)
                .expect("input is registered")
                .0;
            timelines.insert(raw_key.clone(), timeline);
            if let Some(output) = self.output(key) {
                for dep in &output.inputs {
                    if !inputs.contains(dep) {
                        inputs.push(dep.clone());
                    }
                }
            } else if !inputs.contains(key) {
                inputs.push(key.clone());
            }
        }
        let joins = self
            .alignment(formula, &timelines, &references)
            .map_err(error)?;
        let root = self.lower(tokens, raw, &joins).map_err(error)?;
        let node = &self.nodes[root];
        let driver = node
            .driver
            .ok_or_else(|| error("a formula needs a raw input".into()))?;
        let output = Output {
            references,
            inputs,
            driver: self
                .inputs
                .get_index(driver)
                .expect("resolved raw input")
                .0
                .clone(),
            kind: match node.numeric {
                Numeric::Integer(_) => Kind::Integer,
                Numeric::Float => Kind::Float,
            },
            unit: node.unit.clone(),
            lookback_us: node.lookback_us,
        };
        self.outputs.insert(name.into(), (root, output));
        Ok(())
    }

    // Only distinct operand timelines need an explicit join. A reference
    // to a mixed result carries its existing decisions on its own driver.
    fn alignment(
        &mut self,
        formula: &Formula<'_>,
        timelines: &IndexMap<String, usize>,
        references: &[String],
    ) -> Result<IndexMap<usize, usize>, String> {
        if timelines.len() <= 1 {
            if formula.driver.is_some() || !formula.align.is_empty() {
                return Err("single-timeline formulas infer their driver and alignment".into());
            }
            return Ok(IndexMap::new());
        }
        let key = formula
            .driver
            .ok_or("choose a driver when combining timelines")?;
        let &driver = timelines
            .get(key)
            .ok_or_else(|| format!("'{key}' is not an operand timeline"))?;
        for name in references {
            if let Some(output) = self.output(name)
                && output.inputs.len() > 1
                && output.driver != key
            {
                return Err(format!("cannot realign mixed result '{name}'"));
            }
        }
        let mut overrides = IndexMap::new();
        for &(name, policy) in formula.align {
            if name == key
                || !timelines.contains_key(name)
                || overrides.insert(name, policy).is_some()
            {
                return Err(format!("invalid or duplicate secondary '{name}'"));
            }
            if let Alignment::Previous { max_age_us } = policy
                && !(1..=HISTORY_US).contains(&max_age_us)
            {
                return Err("maximum age must be positive and at most 10 seconds".into());
            }
        }
        let mut joins = IndexMap::new();
        for (name, &secondary) in timelines {
            if secondary == driver {
                continue;
            }
            if self.domains[name] != self.domains[key] {
                return Err(format!("'{key}' and '{name}' need the same run and clock"));
            }
            let policy = overrides.get(name.as_str()).copied().unwrap_or_default();
            let join = Join {
                driver,
                secondary,
                policy,
            };
            let id = self
                .joins
                .iter()
                .position(|j| *j == join)
                .unwrap_or_else(|| {
                    self.joins.push(join);
                    self.joins.len() - 1
                });
            joins.insert(secondary, id);
        }
        Ok(joins)
    }

    // Align the largest native subtrees, keeping their transforms at the
    // original cadence. Synthetic edges do not consume syntax depth.
    fn project(&mut self, arg: usize, joins: &IndexMap<usize, usize>) -> usize {
        let node = &self.nodes[arg];
        let Some(&join) = node.driver.and_then(|key| joins.get(&key)) else {
            return arg;
        };
        let spec = self.joins[join];
        let age = match spec.policy {
            Alignment::Exact => 0,
            Alignment::Previous { max_age_us } => max_age_us,
        };
        let id = self.nodes.len();
        self.nodes.push(Node {
            op: Op::Align { arg, join },
            driver: Some(spec.driver),
            numeric: node.numeric,
            unit: node.unit.clone(),
            depth: node.depth,
            lookback_us: node.lookback_us + age,
        });
        id
    }

    fn reference(&mut self, key: &str, raw: &IndexMap<&str, &Descriptor>) -> Result<usize, String> {
        if let Some(&(id, _)) = self.outputs.get(key) {
            return Ok(id);
        }
        if let Some(&id) = self.inputs.get(key) {
            return Ok(id);
        }
        let desc = raw
            .get(key)
            .ok_or_else(|| format!("unknown signal '{key}'"))?;
        let Type::Scalar(ty) = desc.ty else {
            return Err(format!("'{key}' requires a scalar selection"));
        };
        if ty == ScalarType::Bool {
            return Err(format!("'{key}' is boolean"));
        }
        let id = self.nodes.len();
        self.nodes.push(Node {
            op: Op::Input(ty),
            driver: Some(self.inputs.len()),
            unit: desc.unit.clone(),
            numeric: Numeric::scalar(ty),
            depth: 1,
            lookback_us: 0,
        });
        self.inputs.insert(key.into(), id);
        Ok(id)
    }

    fn lower(
        &mut self,
        tokens: &[Token],
        raw: &IndexMap<&str, &Descriptor>,
        joins: &IndexMap<usize, usize>,
    ) -> Result<usize, String> {
        let mut stack = Vec::new();
        for token in tokens {
            let node = match token {
                Token::Reference(key) => {
                    stack.push(self.reference(key, raw)?);
                    continue;
                }
                Token::Literal(n) => Node::constant(*n, 1),
                Token::Binary(op) => {
                    let right = stack.pop().expect("parsed right operand");
                    let left = stack.pop().expect("parsed left operand");
                    let (a, b) = (&self.nodes[left], &self.nodes[right]);
                    let (left, right) =
                        if a.driver.is_some() && b.driver.is_some() && a.driver != b.driver {
                            if a.unit.is_none() || b.unit.is_none() {
                                return Err("independent operands require known units".into());
                            }
                            (self.project(left, joins), self.project(right, joins))
                        } else {
                            (left, right)
                        };
                    self.binary(*op, left, right)?
                }
                _ => {
                    let id = stack.pop().expect("parsed argument");
                    self.unary(token, id)?
                }
            };
            if node.depth > MAX_DEPTH {
                return Err("expression exceeds depth 32 including dependencies".into());
            }
            if node.lookback_us > HISTORY_US {
                return Err("combined lookback exceeds 10 seconds".into());
            }
            stack.push(self.nodes.len());
            self.nodes.push(node);
        }
        Ok(stack.pop().expect("nonempty parsed expression"))
    }

    fn unary(&self, token: &Token, id: usize) -> Result<Node, String> {
        let arg = &self.nodes[id];
        let depth = arg.depth + 1;
        if let Op::Constant(value) = arg.op {
            let Token::Unary(op) = token else {
                return Err("function requires a signal".into());
            };
            return Ok(Node::constant(
                value.unary(*op).map_err(|_| "invalid constant")?,
                depth,
            ));
        }
        let mut unit = arg.unit.clone();
        let mut lookback_us = arg.lookback_us;
        let (op, numeric) = match token {
            Token::Unary(op) => (
                Op::Unary(*op, id),
                if matches!(op, Unary::Float) {
                    Numeric::Float
                } else {
                    arg.numeric
                },
            ),
            Token::Difference(kind) => {
                let numeric = match kind {
                    Difference::Delta => arg.numeric.combine(Binary::Subtract, arg.numeric)?,
                    Difference::Derivative => {
                        unit = unit.as_ref().map(super::derivative_unit);
                        Numeric::Float
                    }
                };
                (Op::Difference(id, *kind), numeric)
            }
            Token::Window(width, kind) => {
                lookback_us += width;
                (Op::Window(id, *width, *kind), arg.numeric.implicit_float()?)
            }
            Token::Convert(to) => {
                let from = unit
                    .as_ref()
                    .ok_or("cannot convert an unknown unit")?
                    .to_string();
                let factor = match (from.as_str(), to.to_string().as_str()) {
                    ("rad/s", "rpm") => 60. / std::f64::consts::TAU,
                    ("rpm", "rad/s") => std::f64::consts::TAU / 60.,
                    ("A", "mA") => 1000.,
                    ("mA", "A") => 0.001,
                    _ => return Err(format!("unsupported conversion from {from} to {to}")),
                };
                unit = Some(to.clone());
                (
                    Op::Unary(Unary::Convert(factor), id),
                    arg.numeric.implicit_float()?,
                )
            }
            _ => unreachable!("only unary operations are lowered here"),
        };
        Ok(Node {
            op,
            numeric,
            driver: arg.driver,
            unit,
            depth,
            lookback_us,
        })
    }

    fn binary(&self, op: Binary, left: usize, right: usize) -> Result<Node, String> {
        let a = &self.nodes[left];
        let b = &self.nodes[right];
        let depth = a.depth.max(b.depth) + 1;
        if let (Some(x), Some(y)) = (a.driver, b.driver)
            && x != y
        {
            return Err("operands must share a single raw timeline".into());
        }
        match op {
            Binary::Add | Binary::Subtract if a.driver != b.driver || a.unit != b.unit => {
                return Err(
                    "addition and subtraction require matching units. Use offset for a bias".into(),
                );
            }
            Binary::Multiply if a.driver.is_some() && b.driver.is_some() => {
                return Err("multiplication requires a constant scale".into());
            }
            Binary::Divide => {
                let Op::Constant(divisor) = b.op else {
                    return Err("division requires a constant divisor".into());
                };
                if divisor.as_float() == 0. {
                    return Err("division by zero".into());
                }
            }
            Binary::Offset if a.driver.is_none() || b.driver.is_some() => {
                return Err("offset requires a signal and a constant bias".into());
            }
            _ => {}
        }
        let numeric = a.numeric.combine(op, b.numeric)?;
        if let (Op::Constant(x), Op::Constant(y)) = (a.op, b.op) {
            return Ok(Node::constant(
                x.binary(op, y).map_err(|_| "constant overflow")?,
                depth,
            ));
        }
        Ok(Node {
            op: Op::Binary(op, left, right),
            numeric,
            driver: a.driver.or(b.driver),
            unit: a.unit.as_ref().or(b.unit.as_ref()).cloned(),
            depth,
            lookback_us: a.lookback_us.max(b.lookback_us),
        })
    }
}

impl Node {
    fn constant(value: Number, depth: usize) -> Self {
        Self {
            op: Op::Constant(value),
            driver: None,
            unit: None,
            numeric: value.numeric(),
            depth,
            lookback_us: 0,
        }
    }
}

fn invalid_key(name: &str) -> Error {
    Error::Definition {
        key: name.into(),
        message: "empty or duplicate workspace key".into(),
    }
}
