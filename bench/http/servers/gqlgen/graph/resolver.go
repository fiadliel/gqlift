package graph

// THIS CODE WILL BE UPDATED WITH SCHEMA CHANGES. PREVIOUS IMPLEMENTATION FOR SCHEMA CHANGES WILL BE KEPT IN THE COMMENT SECTION. IMPLEMENTATION FOR UNCHANGED SCHEMA WILL BE KEPT.

import (
	"context"

	"gqlift.local/bench/gqlgen/graph/model"
)

type Resolver struct{}

// Title is the resolver for the title field.
func (r *postResolver) Title(ctx context.Context, obj *model.Post) (string, error) {
	return fixture(ctx).titleLoader.Load(ctx, obj.ID)
}

// Subtitle is the resolver for the subtitle field.
func (r *postResolver) Subtitle(ctx context.Context, obj *model.Post) (*string, error) {
	title, err := fixture(ctx).titleLoader.Load(ctx, obj.ID)
	return &title, err
}

// Users is the resolver for the users field.
func (r *queryResolver) Users(ctx context.Context) ([]*model.User, error) {
	return fixture(ctx).Users, nil
}

// Posts is the resolver for the posts field.
func (r *userResolver) Posts(ctx context.Context, obj *model.User, first int) ([]*model.Post, error) {
	posts, err := fixture(ctx).postLoader.Load(ctx, obj.ID)
	if first < 0 {
		first = 0
	}
	if first > len(posts) {
		first = len(posts)
	}
	return posts[:first], err
}

// Post returns PostResolver implementation.
func (r *Resolver) Post() PostResolver { return &postResolver{r} }

// Query returns QueryResolver implementation.
func (r *Resolver) Query() QueryResolver { return &queryResolver{r} }

// User returns UserResolver implementation.
func (r *Resolver) User() UserResolver { return &userResolver{r} }

type (
	postResolver  struct{ *Resolver }
	queryResolver struct{ *Resolver }
	userResolver  struct{ *Resolver }
)

// !!! WARNING !!!
// The code below was going to be deleted when updating resolvers. It has been copied here so you have
// one last chance to move it out of harms way if you want. There are two reasons this happens:
//  - When renaming or deleting a resolver the old code will be put in here. You can safely delete
//    it when you're done.
//  - You have helper methods in this file. Move them out to keep these resolver files clean.
/*
	type Resolver struct{}
*/
