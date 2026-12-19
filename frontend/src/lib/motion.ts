export const KINETIC_EASE = [0.22, 1, 0.36, 1] as const;

export const KINETIC_SPRING = {
  type: "spring" as const,
  stiffness: 420,
  damping: 34,
  mass: 0.7,
};

export const KINETIC_SOFT_SPRING = {
  type: "spring" as const,
  stiffness: 320,
  damping: 30,
  mass: 0.85,
};
