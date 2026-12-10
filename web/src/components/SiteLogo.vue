<script setup lang="ts">
import logoUrl from "../../logo.svg";
</script>

<template>
  <img class="site-logo" :src="logoUrl" alt="Vigil" />
</template>

<style scoped>
.site-logo {
  width: 36px;
  height: 36px;
  object-fit: contain;
}
</style>
