# Workflow: review-loop

## Order
{{ORDER_DESCRIPTION}}

## Overview
- **Stages:** 4
- **Entry:** Plan
- **Loops:** Review → Build (changes requested, at most 3 retries)

## Stages

### 1. Plan
- **Goal:** Write a short plan.
- **Next:** → Stage 2

### 2. Build
- **Goal:** Do what the plan says.
- **Next:** → Stage 3

### 3. Review
- **Goal:** Check the result.
- **Next:**
  - If approved: → Stage 4
  - Loop → Stage 2 until approved (when changes requested, at most 3 retries)

### 4. Ship
- **Goal:** Summarise what was done.
- **Next:** End

## Execution Rules
- Anchor every stage to the Order above; keep scope tight.
- On a loop edge, return to the target stage with feedback from the current stage.
